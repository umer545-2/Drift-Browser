//! Drift's Servo engine. The browser starts one for each profile and talks to
//! it in lines of JSON: orders come in, and what happened goes out.

mod screen;

use dpi::PhysicalSize;
use euclid::Scale;
use screen::Screen;
use serde::Deserialize;
use serde_json::{Value, json};
use servo::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{BufRead, Write},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    time::{Duration, Instant},
};
use url::Url;

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Order {
    Open {
        id: u64,
        url: String,
        w: u32,
        h: u32,
        scale: f64,
        dark: bool,
        script: String,
        block: Vec<String>,
    },
    Load {
        id: u64,
        url: String,
    },
    Reload {
        id: u64,
    },
    Go {
        id: u64,
        by: i32,
    },
    Size {
        id: u64,
        w: u32,
        h: u32,
        scale: f64,
    },
    Show {
        id: u64,
        on: bool,
    },
    Focus {
        id: u64,
        on: bool,
    },
    Zoom {
        id: u64,
        to: f32,
    },
    Eval {
        id: u64,
        seq: Option<u64>,
        js: String,
    },
    Move {
        id: u64,
        x: f32,
        y: f32,
    },
    Leave {
        id: u64,
    },
    Button {
        id: u64,
        x: f32,
        y: f32,
        button: u8,
        down: bool,
    },
    Wheel {
        id: u64,
        x: f32,
        y: f32,
        dx: f64,
        dy: f64,
    },
    Key {
        id: u64,
        key: String,
        code: String,
        mods: String,
        down: bool,
        repeat: bool,
    },
    Compose {
        id: u64,
        text: String,
        first: bool,
        done: bool,
    },
    Edit {
        id: u64,
        what: String,
    },
    /// An answer to a menu, list or dialog that was put to the user.
    Pick {
        ask: u64,
        choice: Value,
    },
    Cookies {
        seq: u64,
        url: String,
    },
    SetCookie {
        url: String,
        cookie: String,
    },
    Close {
        id: u64,
    },
    /// Sites the system's engine shows instead.
    Away {
        hosts: Vec<String>,
    },
}

/// How long nothing must move before memory is given back.
const QUIET: Duration = Duration::from_millis(1500);

/// How long a stuck page may hold up closing.
const CLOSING: Duration = Duration::from_secs(3);

enum Msg {
    Order(Order),
    Wake,
    Quit,
}

#[derive(Clone)]
struct Waker(Sender<Msg>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        let _ = self.0.send(Msg::Wake);
    }
}

fn tell(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}").and_then(|()| out.flush());
}

/// What a page is waiting for the user to answer.
enum Ask {
    Menu(ContextMenu),
    List(SelectElement),
    Alert(AlertDialog),
    Confirm(ConfirmDialog),
    Prompt(PromptDialog),
    Files(FilePicker),
}

struct Page {
    view: WebView,
    screen: Rc<Screen>,
}

struct Tab {
    id: u64,
    stale: Cell<bool>,
    asks: Rc<RefCell<HashMap<u64, (EmbedderControlId, Ask)>>>,
    next: Rc<Cell<u64>>,
    block: Vec<String>,
    away: Rc<RefCell<Vec<String>>>,
    /// The browser is taking this page over; the last picture stays up.
    still: Cell<bool>,
}

impl Tab {
    fn ask(&self, id: EmbedderControlId, ask: Ask, kind: &str, more: Value) {
        let n = self.next.get() + 1;
        self.next.set(n);
        self.asks.borrow_mut().insert(n, (id, ask));
        tell(&json!({ "on": "ask", "id": self.id, "ask": n, "kind": kind, "with": more }));
    }
}

fn listed(hosts: &[String], u: &Url) -> bool {
    let host = u.host_str().unwrap_or("");
    hosts.iter().any(|b| host == b || host.strip_suffix(b.as_str()).is_some_and(|h| h.ends_with('.')))
}

/// Files Servo can neither show nor save.
fn is_file(u: &Url) -> bool {
    const KINDS: &str = " pdf zip dmg pkg exe msi gz tgz xz bz2 7z rar iso apk deb rpm csv doc docx xls xlsx ppt pptx epub mp3 m4a wav mp4 mov webm mkv torrent ";
    let last = u.path().rsplit('/').next().unwrap_or("");
    last.rsplit_once('.').is_some_and(|(_, e)| !e.is_empty() && KINDS.contains(&format!(" {} ", e.to_lowercase())))
}

/// Ad hosts are refused, unless the page itself is on one.
fn blocked(block: &[String], url: &Url, page: Option<&Url>) -> bool {
    let hit = |u: &Url| listed(block, u);
    hit(url) && !page.is_some_and(hit)
}

fn place(r: DeviceIntRect) -> Value {
    json!([r.min.x, r.min.y, r.width(), r.height()])
}

impl WebViewDelegate for Tab {
    fn notify_new_frame_ready(&self, _: WebView) {
        self.stale.set(true);
    }
    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        tell(&json!({ "on": "title", "id": self.id, "title": title.unwrap_or_default() }));
    }
    fn notify_url_changed(&self, _: WebView, url: Url) {
        tell(&json!({ "on": "url", "id": self.id, "url": url }));
    }
    fn notify_load_status_changed(&self, v: WebView, s: LoadStatus) {
        let done = match s {
            LoadStatus::Started => false,
            LoadStatus::Complete | LoadStatus::Stopped => true,
            LoadStatus::HeadParsed => return,
        };
        tell(&json!({ "on": "load", "id": self.id, "done": done, "url": v.url() }));
    }
    fn notify_cursor_changed(&self, _: WebView, c: Cursor) {
        tell(&json!({ "on": "cursor", "id": self.id, "cursor": format!("{c:?}") }));
    }
    fn notify_crashed(&self, _: WebView, why: String, _: Option<String>) {
        tell(&json!({ "on": "crash", "id": self.id, "why": why }));
    }
    fn notify_fullscreen_state_changed(&self, _: WebView, on: bool) {
        tell(&json!({ "on": "fullscreen", "id": self.id, "full": on }));
    }
    fn notify_history_changed(&self, _: WebView, all: Vec<Url>, now: usize) {
        tell(&json!({ "on": "history", "id": self.id, "before": all.get(..now).unwrap_or(&[]), "more": all.len() > now + 1 }));
    }
    fn notify_closed(&self, _: WebView) {
        tell(&json!({ "on": "closed", "id": self.id }));
    }
    fn request_navigation(&self, _: WebView, r: NavigationRequest) {
        match r.url.scheme() {
            "http" | "https" | "about" | "blob" | "data" | "file" => r.allow(),
            _ => r.deny(),
        }
    }
    fn request_create_new(&self, _: WebView, r: CreateNewWebViewRequest) {
        // Made without a size, only to learn the address, which arrives as its
        // first navigation; the browser then opens a tab of its own.
        let Ok(screen) = Screen::new(PhysicalSize::new(1, 1), 1.0) else { return };
        let view = r.builder(Rc::new(screen)).delegate(Rc::new(Popup(self.id))).build();
        POPUPS.with_borrow_mut(|p| p.push((view, Instant::now())));
    }
    fn load_web_resource(&self, v: WebView, load: WebResourceLoad) {
        let url = load.request().url.as_url().clone();
        let main = load.request().is_for_main_frame;
        let file = main && is_file(&url);
        if main && (file || listed(&self.away.borrow(), &url)) {
            self.still.set(true);
            tell(&json!({ "on": if file { "file" } else { "away" }, "id": self.id, "url": url }));
            return load.intercept(WebResourceResponse::new(url)).cancel();
        }
        if matches!(format!("{:?}", load.request().destination).as_str(), "Video" | "Audio") {
            tell(&json!({ "on": "media", "id": self.id }));
        }
        if !load.request().is_for_main_frame && blocked(&self.block, &url, v.url().as_ref()) {
            load.intercept(WebResourceResponse::new(url)).cancel();
        }
    }
    fn show_console_message(&self, _: WebView, _: ConsoleLogLevel, text: String) {
        // How our own page script reports; see page.js.
        if let Some(note) = text.strip_prefix("drift\u{1}") {
            tell(&json!({ "on": "note", "id": self.id, "text": note }));
        }
    }
    fn show_embedder_control(&self, _: WebView, c: EmbedderControl) {
        let id = c.id();
        match c {
            EmbedderControl::ContextMenu(m) => {
                let items: Vec<Value> = m
                    .items()
                    .iter()
                    .map(|i| match i {
                        ContextMenuItem::Item { label, enabled, .. } => json!({ "label": label, "on": enabled }),
                        ContextMenuItem::Separator => Value::Null,
                    })
                    .collect();
                let about = m.element_info();
                let more = json!({ "at": place(m.position()), "items": items, "link": about.link_url, "image": about.image_url });
                self.ask(id, Ask::Menu(m), "menu", more);
            }
            EmbedderControl::SelectElement(s) => {
                let one = |o: &SelectElementOption| json!({ "id": o.id, "label": o.label, "on": !o.is_disabled });
                let items: Vec<Value> = s
                    .options()
                    .iter()
                    .flat_map(|o| match o {
                        SelectElementOptionOrOptgroup::Option(o) => vec![one(o)],
                        SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                            [json!({ "label": label, "on": false })].into_iter().chain(options.iter().map(one)).collect()
                        }
                    })
                    .collect();
                let more = json!({ "at": place(s.position()), "items": items, "now": s.selected_options() });
                self.ask(id, Ask::List(s), "list", more);
            }
            EmbedderControl::SimpleDialog(SimpleDialog::Alert(d)) => {
                let more = json!({ "text": d.message() });
                self.ask(id, Ask::Alert(d), "alert", more);
            }
            EmbedderControl::SimpleDialog(SimpleDialog::Confirm(d)) => {
                let more = json!({ "text": d.message() });
                self.ask(id, Ask::Confirm(d), "confirm", more);
            }
            EmbedderControl::SimpleDialog(SimpleDialog::Prompt(d)) => {
                let more = json!({ "text": d.message(), "value": d.current_value() });
                self.ask(id, Ask::Prompt(d), "prompt", more);
            }
            EmbedderControl::FilePicker(f) => {
                let more = json!({ "many": f.allow_select_multiple(), "folder": f.select_directory() });
                self.ask(id, Ask::Files(f), "files", more);
            }
            _ => {}
        }
    }
    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        let gone: Vec<u64> = self.asks.borrow().iter().filter(|(_, a)| a.0 == id).map(|(n, _)| *n).collect();
        for n in gone {
            self.asks.borrow_mut().remove(&n);
            tell(&json!({ "on": "unask", "id": self.id, "ask": n }));
        }
    }
}

thread_local! {
    static POPUPS: RefCell<Vec<(WebView, Instant)>> = const { RefCell::new(Vec::new()) };
}

/// Stands in for a new window until its address is known.
struct Popup(u64);

impl WebViewDelegate for Popup {
    fn request_navigation(&self, _: WebView, r: NavigationRequest) {
        if matches!(r.url.scheme(), "http" | "https") {
            tell(&json!({ "on": "new", "id": self.0, "url": r.url }));
            r.deny();
        } else {
            r.allow();
        }
    }
}

fn answer(a: Ask, choice: &Value) {
    let yes = choice.as_bool().unwrap_or(!choice.is_null());
    match a {
        Ask::Menu(m) => {
            let action = choice.as_u64().and_then(|i| match m.items().get(i as usize) {
                Some(ContextMenuItem::Item { action, .. }) => Some(*action),
                _ => None,
            });
            match action {
                Some(a) => m.select(a),
                None => m.dismiss(),
            }
        }
        Ask::List(mut s) => {
            if let Some(i) = choice.as_u64() {
                s.select(vec![i as usize]);
            }
            s.submit();
        }
        Ask::Alert(d) => d.confirm(),
        Ask::Confirm(d) if yes => d.confirm(),
        Ask::Confirm(d) => d.dismiss(),
        Ask::Prompt(mut d) => match choice.as_str() {
            Some(t) => {
                d.set_current_value(t);
                d.confirm();
            }
            None => d.dismiss(),
        },
        Ask::Files(mut f) => {
            let paths: Vec<PathBuf> = choice.as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(Into::into).collect();
            if paths.is_empty() {
                return f.dismiss();
            }
            f.select(&paths);
            f.submit();
        }
    }
}

fn plain(v: JSValue) -> Value {
    match v {
        JSValue::Undefined | JSValue::Null => Value::Null,
        JSValue::Boolean(b) => b.into(),
        JSValue::Number(n) => json!(n),
        JSValue::String(s) => s.into(),
        JSValue::Array(a) => a.into_iter().map(plain).collect(),
        JSValue::Object(o) => o.into_iter().map(|(k, v)| (k, plain(v))).collect::<serde_json::Map<_, _>>().into(),
        _ => Value::Null,
    }
}

struct Engine {
    pages: HashMap<u64, (Page, Rc<Tab>)>,
    asks: Rc<RefCell<HashMap<u64, (EmbedderControlId, Ask)>>>,
    next: Rc<Cell<u64>>,
    away: Rc<RefCell<Vec<String>>>,
    servo: Servo,
}

impl Engine {
    fn send(&self, id: u64, e: InputEvent) {
        if let Some((p, _)) = self.pages.get(&id) {
            p.view.notify_input_event(e);
        }
    }

    fn open(&mut self, o: Order) {
        let Order::Open { id, url, w, h, scale, dark, script, block } = o else { return };
        let Ok(url) = Url::parse(&url) else { return };
        let screen = match Screen::new(PhysicalSize::new(w.max(1), h.max(1)), scale) {
            Ok(s) => Rc::new(s),
            Err(e) => return tell(&json!({ "on": "crash", "id": id, "why": format!("{e:?}") })),
        };
        let tab = Rc::new(Tab {
            id,
            stale: Cell::default(),
            asks: self.asks.clone(),
            next: self.next.clone(),
            block,
            away: self.away.clone(),
            still: Cell::default(),
        });
        let content = Rc::new(UserContentManager::new(&self.servo));
        content.add_script(Rc::new(UserScript::new(script, None)));
        let view = WebViewBuilder::new(&self.servo, screen.clone())
            .url(url)
            .hidpi_scale_factor(Scale::new(scale as f32))
            .user_content_manager(content)
            .delegate(tab.clone())
            .build();
        view.notify_theme_change(if dark { Theme::Dark } else { Theme::Light });
        tell(&json!({ "on": "view", "id": id, "layer": screen.number() }));
        self.pages.insert(id, (Page { view, screen }, tab));
    }

    fn obey(&mut self, o: Order) {
        let at = |x: f32, y: f32| WebViewPoint::from(DevicePoint::new(x, y));
        let page = |id: u64| self.pages.get(&id).map(|(p, _)| p);
        match o {
            Order::Open { .. } => self.open(o),
            Order::Load { id, url } => {
                if let (Some((p, t)), Ok(u)) = (self.pages.get(&id), Url::parse(&url)) {
                    t.still.set(false);
                    p.view.load(u);
                }
            }
            Order::Reload { id } => drop(page(id).map(|p| p.view.reload())),
            Order::Go { id, by } => {
                if let Some(p) = page(id) {
                    if by < 0 && p.view.can_go_back() {
                        p.view.go_back(1);
                    } else if by > 0 && p.view.can_go_forward() {
                        p.view.go_forward(1);
                    }
                }
            }
            Order::Size { id, w, h, scale } => {
                if let Some(p) = page(id) {
                    p.screen.set_scale(scale);
                    p.view.set_hidpi_scale_factor(Scale::new(scale as f32));
                    p.view.resize(PhysicalSize::new(w.max(1), h.max(1)));
                }
            }
            Order::Show { id, on } => {
                if let Some(p) = page(id) {
                    if on { p.view.show() } else { p.view.hide() }
                }
            }
            Order::Focus { id, on } => drop(page(id).map(|p| p.view.set_focused(on))),
            Order::Zoom { id, to } => drop(page(id).map(|p| p.view.set_page_zoom(to))),
            Order::Eval { id, seq, js } => {
                let done = move |v: Value| {
                    if let Some(seq) = seq {
                        tell(&json!({ "on": "result", "seq": seq, "value": v }));
                    }
                };
                match page(id) {
                    Some(p) => p.view.evaluate_javascript(js, move |r| match r {
                        Ok(v) => done(plain(v)),
                        Err(_) => done(Value::Null),
                    }),
                    None => done(Value::Null),
                }
            }
            Order::Move { id, x, y } => self.send(id, InputEvent::MouseMove(MouseMoveEvent::new(at(x, y)))),
            Order::Leave { id } => self.send(id, InputEvent::MouseLeftViewport(MouseLeftViewportEvent::default())),
            Order::Button { id, x, y, button, down } => {
                let action = if down { MouseButtonAction::Down } else { MouseButtonAction::Up };
                let button =
                    [MouseButton::Primary, MouseButton::Secondary, MouseButton::Auxiliary, MouseButton::Back, MouseButton::Forward]
                        [usize::from(button).min(4)];
                self.send(id, InputEvent::MouseButton(MouseButtonEvent::new(action, button, at(x, y))));
            }
            Order::Wheel { id, x, y, dx, dy } => {
                let delta = WheelDelta { x: dx, y: dy, z: 0.0, mode: WheelMode::DeltaPixel };
                self.send(id, InputEvent::Wheel(WheelEvent::new(delta, at(x, y), Modifiers::empty())));
            }
            Order::Key { id, key, code, mods, down, repeat } => {
                let state = if down { KeyState::Down } else { KeyState::Up };
                let key = key.parse().unwrap_or(Key::Named(NamedKey::Unidentified));
                let code = code.parse().unwrap_or(Code::Unidentified);
                let mods = mods.chars().fold(Modifiers::empty(), |m, c| {
                    m | match c {
                        's' => Modifiers::SHIFT,
                        'c' => Modifiers::CONTROL,
                        'a' => Modifiers::ALT,
                        _ => Modifiers::META,
                    }
                });
                let e = KeyboardEvent::new_without_event(state, key, code, Location::Standard, mods, repeat, false);
                self.send(id, InputEvent::Keyboard(e));
            }
            Order::Compose { id, text, first, done } => {
                let step = |state, data| self.send(id, InputEvent::Ime(ImeEvent::Composition(CompositionEvent { state, data })));
                if first {
                    step(CompositionState::Start, String::new());
                }
                step(if done { CompositionState::End } else { CompositionState::Update }, text);
            }
            Order::Edit { id, what } => {
                let action = match what.as_str() {
                    "copy" => ClipboardAction::Copy,
                    "cut" => ClipboardAction::Cut,
                    _ => ClipboardAction::Paste,
                };
                self.send(id, InputEvent::EditingAction(action));
            }
            Order::Pick { ask, choice } => {
                let a = self.asks.borrow_mut().remove(&ask);
                if let Some((_, a)) = a {
                    answer(a, &choice);
                }
            }
            Order::Cookies { seq, url } => {
                let all =
                    Url::parse(&url).map(|u| self.servo.site_data_manager().cookies_for_url(u, CookieSource::HTTP)).unwrap_or_default();
                let all: Vec<String> = all.iter().map(ToString::to_string).collect();
                tell(&json!({ "on": "result", "seq": seq, "value": all }));
            }
            Order::SetCookie { url, cookie } => {
                if let (Ok(u), Ok(c)) = (Url::parse(&url), cookie::Cookie::parse(cookie)) {
                    self.servo.site_data_manager().set_cookie_for_url(u, c, None);
                }
            }
            Order::Away { hosts } => *self.away.borrow_mut() = hosts,
            Order::Close { id } => {
                self.pages.remove(&id);
            }
        }
    }

    /// Returns whether anything was drawn.
    fn draw(&self) -> bool {
        let mut drew = false;
        for (p, t) in self.pages.values() {
            if t.stale.replace(false) && !t.still.get() {
                p.view.paint();
                p.screen.present();
                drew = true;
            }
        }
        POPUPS.with_borrow_mut(|p| p.retain(|(_, t)| t.elapsed() < Duration::from_secs(10)));
        drew
    }
}

fn listen(send: Sender<Msg>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str(&line) {
                Ok(o) => drop(send.send(Msg::Order(o))),
                Err(e) => eprintln!("order not understood: {e}"),
            }
        }
        // The browser is gone, or wants this engine to finish.
        let _ = send.send(Msg::Quit);
    });
}

fn run(mut e: Engine, inbox: &Receiver<Msg>) {
    let mut busy = Some(Instant::now());
    loop {
        let moving = e.pages.values().any(|(p, _)| p.view.animating());
        let first = match inbox.recv_timeout(if moving {
            Duration::from_millis(8)
        } else {
            if busy.is_some() { QUIET } else { Duration::from_secs(5) }
        }) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        for m in first.into_iter().chain(inbox.try_iter()) {
            match m {
                Msg::Order(o) => e.obey(o),
                Msg::Wake => {}
                Msg::Quit => {
                    std::thread::spawn(|| {
                        std::thread::sleep(CLOSING);
                        std::process::exit(0);
                    });
                    // Servo saves logins when it is closed properly.
                    e.asks.borrow_mut().clear();
                    e.pages.clear();
                    return;
                }
            }
        }
        e.servo.spin_event_loop();
        if e.draw() {
            busy = Some(Instant::now());
        }
        if busy.is_some_and(|t| t.elapsed() > QUIET) {
            busy = None;
            e.pages.values().for_each(|(p, _)| p.screen.rest());
            screen::give_back();
        }
    }
}

fn main() {
    let data: PathBuf = std::env::args_os().nth(1).expect("the profile's folder").into();
    let _ = std::fs::create_dir_all(&data);
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    screen::settle();
    screen::confine(&data);
    let mut p = Preferences::default();
    // Finished enough to help far more sites than they break.
    for name in [
        "dom_adoptedstylesheet_enabled",
        "dom_async_clipboard_enabled",
        "dom_cookiestore_enabled",
        "dom_exec_command_enabled",
        "dom_fontface_enabled",
        "dom_indexeddb_enabled",
        "dom_intersection_observer_enabled",
        "dom_offscreen_canvas_enabled",
        "dom_permissions_enabled",
        "dom_sanitizer_enabled",
        "dom_storage_manager_api_enabled",
        "dom_visual_viewport_enabled",
        "dom_web_animations_enabled",
        "layout_css_aspect_ratio_enabled",
        "layout_css_backdrop_filter_enabled",
        "layout_css_columns_enabled",
        "layout_css_container_queries_enabled",
        "layout_css_font_variations_enabled",
        "layout_css_writing_mode_enabled",
    ] {
        p.set_value(name, PrefValue::Bool(true));
    }
    // Everything it loads is kept in memory otherwise.
    p.network_http_cache_size = 1;
    p.js_mem_gc_low_frequency_heap_growth = 105;
    p.js_mem_gc_malloc_threshold_base_mb = 4;
    p.js_mem_gc_empty_chunk_count_min = 0;
    let (send, inbox) = channel();
    listen(send.clone());
    let opts = Opts { config_dir: Some(data), ..Default::default() };
    let servo = ServoBuilder::default().opts(opts).preferences(p).event_loop_waker(Box::new(Waker(send))).build();
    tell(&json!({ "on": "ready" }));
    run(Engine { pages: HashMap::new(), asks: Rc::default(), next: Rc::default(), away: Rc::default(), servo }, &inbox);
    tell(&json!({ "on": "bye" }));
}

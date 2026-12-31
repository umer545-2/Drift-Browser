#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod boost;
mod control;
mod downloads;
mod extensions;
mod mods;
mod page;
mod platform;
mod servo;
mod state;
mod wallpaper;
#[cfg_attr(windows, path = "webext_windows.rs")]
mod webext;

use control::{Call, Reply, Server};
use downloads::{DlEvent, Download, Quality, Tools};
use page::Page;
use serde::Deserialize;
use serde_json::{Value, json};
use state::{Folder, Link, Pick, Route, Site, State};
use std::{
    collections::HashMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget},
    window::{Fullscreen, ResizeDirection, Window, WindowBuilder, WindowId},
};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, http::Response};

const UI_HTML: &str = include_str!("ui/index.html");
const AGENT_JS: &str = include_str!("agent.js");
const ENGINE_JS: &str = include_str!("engine.js");
const PAGE_JS: &str = include_str!("page.js");
const ZAP_JS: &str = include_str!("zap.js");
/// The frontend tools, added to a page when they are opened.
const TOOLS_JS: &str = include_str!("tools.js");
const BLOCKLIST: &str = include_str!("blocklist.txt");
const UI_URL: &str = if cfg!(windows) { "http://drift.ui/" } else { "drift://ui/" };
const UI_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src https: http: data: drift:; font-src 'self' data: https: drift:";
/// Whether any profile has a mod on that runs code in the interface. Only then
/// may the interface fetch things from the web.
static FEATURES: AtomicBool = AtomicBool::new(false);
const GAP: f64 = 8.0;
/// Height of the tab strip and toolbar when tabs are on top; see index.html.
const TOP: f64 = 84.0;
const TICK: Duration = Duration::from_secs(5);
/// How often to look for tabs to put to sleep while any are out of sight.
const FAST_TICK: Duration = Duration::from_millis(700);
/// How long to leave a tab alone after finding it busy.
const BUSY_WAIT: Duration = Duration::from_secs(8);
/// How long the collapsed sidebar takes to slide in or out, and how often it
/// moves while it does.
const SLIDE: Duration = Duration::from_millis(220);
const FRAME: Duration = Duration::from_millis(8);
const SETTLE: u8 = 12;
/// How long a controller's tab stays awake out of sight between steps.
const HOLD: Duration = Duration::from_secs(60);
const SAVE_DELAY: Duration = Duration::from_secs(2);
const LOAD_LIMIT: Duration = Duration::from_secs(30);

/// Marks events of a page that is getting ready behind the one on show.
const SPARE: u64 = 1 << 63;
/// How long a site may take to prove itself in Servo, and how long the old
/// picture stays when the other engine does not say it has drawn anything.
const TRIAL: Duration = Duration::from_secs(12);
const SWAP_LIMIT: Duration = Duration::from_secs(5);

/// Asked before a tab sleeps: is it playing something, or holding typed text?
const BUSY_JS: &str = r#"(() => {
  const media = [...document.querySelectorAll("video,audio")].some(e => !e.paused && !e.ended && !e.muted);
  return JSON.stringify({ busy: media || !!window.__driftTyped?.(), media, y: scrollY });
})()"#;

enum Ev {
    /// A message from the interface of this window.
    Ui(WindowId, String),
    /// The process that shows a window's interface ended.
    UiGone(WindowId),
    Command(String),
    Title(u64, String),
    Load(u64, bool, String),
    OpenFrom(u64, String),
    /// A message from a page. Untrusted: any page can send these.
    Page(u64, String),
    BlockerReady,
    Busy(u64, String),
    Crashed(u64),
    FileStarted(u64, String, PathBuf),
    FileDone(String, Option<PathBuf>, bool),
    Dl(u64, DlEvent),
    ToolStep(String),
    ToolsReady(Result<Tools, String>),
    Control(Call, Reply),
    /// From a profile's Servo, and which start of it.
    Servo(u64, u64, Value),
    /// What a page had in Servo, for the engine that takes over: the site's
    /// cookies, and how far down it was scrolled.
    HandOver(u64, String, Vec<String>, f64),
    /// A new wallpaper for a profile: its name, credit and source.
    Wallpaper(u64, Result<[String; 3], String>),
    /// Pictures found for a profile's window, and for which words.
    Pictures(u64, String, Result<Vec<wallpaper::Found>, String>),
    /// An extension a profile asked for, unpacked and waiting for a yes.
    Offer(u64, Result<extensions::Offer, String>),
    /// What a profile's extensions ask of the browser, by its store.
    Extension([u8; 16], webext::Tell),
    /// What a page answered to a mod of this profile, by ticket.
    ModAnswer(u64, u64, String),
    /// A color picked from the screen, for the tools of this page.
    Picked(u64, String),
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Ui {
    Ready,
    Drag,
    Resize {
        dir: String,
    },
    Window {
        op: String,
    },
    Sidebar {
        width: f64,
    },
    Reveal {
        on: bool,
        #[serde(default)]
        still: bool,
    },
    Tint {
        rgb: [u8; 3],
    },
    /// Gets the extension of the store page that is open.
    ExtGet,
    /// An extension's file from this computer, as base64.
    ExtFile {
        data: String,
    },
    /// The answer to the offer that came of it.
    ExtAdd {
        yes: bool,
    },
    ExtSwitch {
        key: String,
        on: bool,
    },
    ExtRemove {
        key: String,
    },
    /// Looks for a newer version in the store it came from.
    ExtUpdate {
        key: String,
    },
    /// Clicks an extension's button at `rect`, for this page. No key means
    /// the uBlock Origin that comes with the app.
    ExtClick {
        #[serde(default)]
        key: String,
        rect: [f64; 4],
    },
    ExtOptions {
        key: String,
    },
    /// Whether an extension gets the extra access it asked for.
    ExtAnswer {
        ticket: u64,
        yes: bool,
    },
    /// A built-in design, or nothing.
    Wallpaper {
        name: String,
    },
    WallpaperShow {
        percent: u8,
    },
    /// A picture from this computer, as base64.
    WallpaperFile {
        data: String,
    },
    WallpaperGet {
        url: String,
        #[serde(default)]
        credit: String,
        #[serde(default)]
        source: String,
    },
    WallpaperFind {
        q: String,
        page: u32,
    },
    Overlay {
        on: bool,
    },
    /// Where a menu is open over the page, with tabs on top.
    Menu {
        rect: Option<[f64; 4]>,
    },
    Open {
        input: String,
        new: bool,
    },
    Activate {
        id: u64,
    },
    Close {
        id: u64,
    },
    Pin {
        id: u64,
    },
    Move {
        id: u64,
        before: Option<u64>,
    },
    Split {
        id: Option<u64>,
    },
    Command {
        name: String,
    },
    Suggest {
        q: String,
    },
    Bookmark,
    RemoveBookmark {
        url: String,
    },
    ClearHistory,
    ProfileAdd {
        name: String,
        color: String,
    },
    ProfileSwitch {
        id: u64,
    },
    /// The answer to who is browsing.
    ProfilePick {
        id: u64,
    },
    /// Settings of the whole app.
    App {
        ask_profile: bool,
        light: bool,
        show_memory: bool,
    },
    Memory,
    ProfileEdit {
        id: u64,
        name: String,
        color: String,
    },
    ProfileDelete {
        id: u64,
    },
    ProfileControl {
        id: u64,
        on: bool,
    },
    Settings {
        sleep_after_secs: u64,
        search: String,
        block_ads: bool,
        split_rows: bool,
        top_tabs: bool,
        servo: bool,
    },
    RenameTab {
        id: u64,
        name: String,
    },
    PinHere {
        id: u64,
    },
    ResetPin {
        id: u64,
    },
    Duplicate {
        id: u64,
    },
    SleepNow {
        id: u64,
    },
    Pause {
        id: u64,
    },
    TabFolder {
        id: u64,
        folder: Option<u64>,
    },
    FolderAdd {
        name: String,
        tab: Option<u64>,
    },
    FolderEdit {
        id: u64,
        name: String,
        open: bool,
        color: String,
    },
    FolderDelete {
        id: u64,
    },
    MoveProfile {
        id: u64,
        profile: u64,
    },
    Route {
        host: String,
        profile: Option<u64>,
    },
    Boost {
        boost: boost::Boost,
    },
    BoostDelete {
        host: String,
    },
    /// Writes a mod, new or changed.
    ModSave {
        it: mods::Mod,
        on: bool,
    },
    ModSwitch {
        key: String,
        on: bool,
    },
    ModRemove {
        key: String,
    },
    /// A mod's zip from this computer, as base64.
    ModFile {
        data: String,
    },
    ModShare {
        key: String,
    },
    ModFolder,
    ModsOff,
    /// The mods' features have started and the interface still answers.
    ModsFine,
    /// What a mod wants to remember.
    ModKeep {
        key: String,
        values: Value,
    },
    /// The shortcuts mods asked for.
    ModKeys {
        keys: Vec<String>,
    },
    /// Runs a mod's function in the open page.
    ModPage {
        ticket: u64,
        js: String,
    },
    Glance {
        op: String,
    },
    Copy {
        text: String,
    },
    Library {
        q: String,
    },
    ReopenClosed {
        id: u64,
    },
    Download {
        url: Option<String>,
        quality: Quality,
        signed_in: bool,
    },
    DownloadCancel {
        id: u64,
    },
    DownloadClear,
    DownloadShow {
        id: u64,
    },
    ToolsInstall,
    Find {
        q: String,
        back: bool,
    },
}

/// The system's copy of a page, loading unseen behind Servo's.
struct Spare {
    view: WebView,
    /// The tab its events are for; changed when it takes over.
    slot: Arc<AtomicU64>,
    url: String,
    title: Option<String>,
    painted: bool,
    done: bool,
    since: Instant,
}

/// What to do once the system's engine has a page.
#[derive(Clone, PartialEq)]
enum After {
    Nothing,
    DevTools,
    Print,
    Find(String, bool),
    /// A file to download.
    File(String),
}

struct Live {
    view: Page,
    spare: Option<Spare>,
    /// Set while the system's engine takes the page over from Servo.
    swap: Option<(After, Instant)>,
    /// Pages to go back to in Servo's own history.
    before: Vec<String>,
    loading: Option<Instant>,
    zoom: f64,
    restore: f64,
    shown: bool,
    playing: bool,
    hold: Option<Instant>,
    design: Option<Design>,
}

impl Live {
    /// Puts the frontend tools into the page as they were, if they are open.
    fn draw_design(&self) {
        if let Some(d) = &self.design {
            self.view.run(&format!("{TOOLS_JS};__driftTools.set({}, {})", json!(d.modes), d.width.unwrap_or(0.0)));
        }
    }
}

/// The frontend tools of a page, kept while it moves to other addresses.
#[derive(Default)]
struct Design {
    /// Which are on, separated by commas.
    modes: String,
    /// How wide the page is held, in its own pixels.
    width: Option<f64>,
}

/// A controller waiting for a tab to finish loading.
struct Waiter {
    tab: u64,
    then: Option<Call>,
    reply: Reply,
}

/// One window. Each shows a single profile, and a profile has one window at most.
struct Win {
    profile: u64,
    // Before the window, so it is gone first.
    ui: WebView,
    window: Window,
    overlay: bool,
    /// In compact mode the sidebar is out, or on its way out, over the page.
    reveal: bool,
    /// How far out it is: 0 is away, 1 is fully out.
    panel: f64,
    slide: Option<Slide>,
    /// Frames left to put the window buttons back after the system moved them.
    settle: u8,
    /// Compact mode ends once the sidebar has finished sliding in.
    docking: bool,
    /// Whether the interface is above the pages, and the menu it is there for.
    /// None when unknown.
    layer: Option<(bool, Option<[f64; 4]>)>,
    menu: Option<[f64; 4]>,
    page_fullscreen: bool,
    /// A tab previewed over the page, not yet in the tab list.
    glance: Option<u64>,
    /// The tab whose elements are being picked for hiding.
    zapping: Option<u64>,
    /// Shortcuts that belong to mods, like "mod+shift+k".
    mod_keys: Vec<String>,
    /// When the mods' features started, until the interface answers again.
    mods_since: Option<Instant>,
    /// The window is minimized, so even the current tab may sleep.
    away: bool,
    focused: bool,
    controlled: Option<Instant>,
    ui_ready: bool,
    ui_dirty: bool,
    /// The tabs as the interface last got them.
    sent: HashMap<u64, Value>,
}

struct App {
    /// Every mod there is, as its files were last read.
    mods: Vec<mods::Mod>,
    /// What went wrong with one, for the Mods page.
    mod_trouble: Option<String>,
    live: HashMap<u64, Live>,
    /// The window being worked on, which is the last used one between events.
    win: Win,
    others: Vec<Win>,
    /// Profiles waiting for a window, and whether it should come to the front.
    to_open: Vec<(u64, bool)>,
    /// Profiles whose window could not be made.
    stuck: Vec<u64>,
    ctx: WebContext,
    server: Option<Server>,
    state: State,
    proxy: EventLoopProxy<Ev>,
    data: PathBuf,
    /// Started with --background: never comes to the front by itself.
    quiet: bool,
    /// Ad blocking as the engine was started with, which Windows needs.
    block: bool,
    downloads: Vec<Download>,
    tools: Tools,
    tools_busy: Option<String>,
    tools_error: Option<String>,
    waiters: Vec<Waiter>,
    asked: HashMap<u64, Instant>,
    /// Each profile's Servo while it has pages, and which start it is.
    engines: HashMap<u64, (u64, Rc<servo::Link>)>,
    starts: u64,
    /// Pages to go back to that the tab's engine does not know about.
    trail: HashMap<u64, Vec<String>>,
    /// Back and forward history of sleeping tabs.
    saved: HashMap<u64, platform::Saved>,
    /// Extensions waiting for a yes, by profile.
    offers: HashMap<u64, extensions::Offer>,
    /// Asking who is browsing. Until then no page is awake.
    picking: bool,
    /// Marks messages from our own page script; see page.js.
    token: String,
    save_at: Option<Instant>,
}

type Outcome = Result<Value, String>;

impl App {
    // ---- windows -------------------------------------------------------

    fn wins(&self) -> impl Iterator<Item = &Win> {
        std::iter::once(&self.win).chain(&self.others)
    }

    /// Makes another window the one being worked on.
    fn enter(&mut self, is: impl Fn(&Win) -> bool) -> bool {
        if !is(&self.win) {
            let Some(i) = self.others.iter().position(is) else { return false };
            std::mem::swap(&mut self.win, &mut self.others[i]);
        }
        self.state.current = self.win.profile;
        true
    }

    /// Does something in a window, then returns to the one before.
    fn within(&mut self, is: impl Fn(&Win) -> bool, act: impl FnOnce(&mut Self)) {
        let home = self.win.window.id();
        if self.enter(is) {
            act(self);
        }
        self.enter(|w| w.window.id() == home);
    }

    fn each(&mut self, act: impl Fn(&mut Self)) {
        let all: Vec<WindowId> = self.wins().map(|w| w.window.id()).collect();
        for id in all {
            self.within(|w| w.window.id() == id, &act);
        }
    }

    /// Brings a profile's window to the front, opening it if needed.
    fn go_to_profile(&mut self, id: u64) {
        if let Some(w) = self.wins().find(|w| w.profile == id) {
            if !self.quiet {
                w.window.set_minimized(false);
                w.window.set_focus();
            }
            return;
        }
        if self.state.profile(id).is_some() {
            self.to_open.push((id, true));
        }
    }

    /// Someone said who is browsing: the window becomes that profile's.
    fn pick(&mut self, id: u64) {
        if !self.picking || self.state.profile(id).is_none() {
            return;
        }
        self.picking = false;
        self.win.profile = id;
        self.state.current = id;
        self.win.sent.clear();
        self.retitle();
        self.changed();
        self.show();
        self.focus_page();
    }

    fn open_pending(&mut self, target: &EventLoopWindowTarget<Ev>) {
        for (id, front) in std::mem::take(&mut self.to_open) {
            if self.wins().any(|w| w.profile == id) {
                continue;
            }
            let Some(p) = self.state.profile(id) else { continue };
            let back = self.quiet || !front;
            match new_window(target, &mut self.ctx, &self.data, &self.proxy, p, self.block, back, Some(&self.win)) {
                Ok(w) => self.others.push(w),
                Err(e) => {
                    eprintln!("could not open a window: {e}");
                    self.stuck.push(id);
                }
            }
            self.retitle();
            self.changed();
        }
    }

    /// Windows say whose they are once there is more than one profile.
    fn retitle(&self) {
        for w in self.wins() {
            let name = self.state.profile(w.profile).map_or("", |p| &p.name);
            w.window.set_title(&if self.state.profiles.len() > 1 && !self.picking { format!("{name} – Drift") } else { "Drift".into() });
        }
    }

    /// Closes the current window. The last one takes the app with it.
    fn close_window(&mut self) {
        if self.others.is_empty() {
            let _ = self.proxy.send_event(Ev::Command("quit".into()));
            return;
        }
        self.end_glance(false);
        let gone: Vec<u64> = self.state.cur().tabs.iter().map(|t| t.id).collect();
        for id in &gone {
            self.sleep(*id);
        }
        self.waiters.retain(|w| !gone.contains(&w.tab));
        self.win = self.others.pop().expect("checked above");
        self.state.current = self.win.profile;
        self.changed();
    }

    /// The interface needs drawing again. What changed may show in any window.
    fn dirty(&mut self) {
        self.win.ui_dirty = true;
        self.others.iter_mut().for_each(|w| w.ui_dirty = true);
    }

    fn changed(&mut self) {
        self.dirty();
        self.save_at.get_or_insert_with(|| Instant::now() + SAVE_DELAY);
    }

    fn save(&mut self) {
        self.save_at = None;
        self.state.open = self.wins().map(|w| w.profile).collect();
        if let Err(e) = self.state.save(&self.data.join("state.json")) {
            eprintln!("could not save: {e}");
        }
    }

    fn download_dir(&self) -> PathBuf {
        let user = || directories::UserDirs::new().and_then(|d| d.download_dir().map(Into::into));
        self.state.cur().settings.download_dir.clone().or_else(user).unwrap_or_else(|| self.data.join("downloads"))
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn test(&mut self, line: &str) {
        match line.split_once(' ') {
            Some(("do", c)) => self.command(c),
            Some(("beat", t)) => {
                let late = state::now_ms().saturating_sub(t.parse().unwrap_or(0));
                if late > 30 {
                    mark(&format!("stall {late}"));
                }
            }
            Some(("state", _)) => {
                let w = &self.win;
                let l = self.state.cur().active.and_then(|id| self.live.get(&id));
                println!(
                    "state size={:?} overlay={} full={} away={} minimized={} top={} shown={:?} spare={:?} swap={:?}",
                    w.window.inner_size().to_logical::<f64>(w.window.scale_factor()),
                    w.overlay,
                    w.page_fullscreen,
                    w.away,
                    w.window.is_minimized(),
                    self.state.cur().settings.top_tabs,
                    l.map(|l| l.shown),
                    l.map(|l| l.spare.is_some()),
                    l.map(|l| l.swap.is_some())
                );
            }
            Some(("inspecting", _)) => {
                let v = self.state.cur().active.and_then(|id| self.live.get(&id)).and_then(|l| l.view.system());
                println!("inspecting {:?}", v.map(|v| v.is_devtools_open()));
            }
            Some(("find", q)) => {
                if let Some(id) = self.state.cur().active {
                    self.in_system(id, After::Find(q.into(), false));
                }
            }
            Some(("ui", js)) => {
                let _ = self.win.ui.evaluate_script_with_callback(js, |r| println!("ui {r}"));
            }
            Some(("shot", path)) => platform::test_shot(&self.win.ui, path),
            Some(("glide", _)) => {
                let at = platform::glide_now(&self.win.ui, &self.win.window);
                println!("glide {} {at:?} panel {} moving {}", state::now_ms(), self.win.panel, self.win.slide.is_some());
            }
            Some(("pid", _)) => {
                let v = self.state.cur().active.and_then(|id| self.live.get(&id)).and_then(|l| l.view.system());
                println!("pid {}", v.map_or(0, platform::page_pid));
            }
            Some(("panel", js)) => webext::ask_panel(webext::UBLOCK, js),
            Some(("ext", rest)) => {
                let (key, js) = rest.split_once(' ').unwrap_or((rest, "1"));
                webext::ask_panel(key, js);
            }
            Some(("extensions", _)) => println!("extensions {}", webext::report()),
            Some(("minimize", v)) => self.win.window.set_minimized(v == "on"),
            Some(("js", js)) => {
                let Some(l) = self.state.cur().active.and_then(|id| self.live.get(&id)) else {
                    return println!("asleep minimized={}", self.win.window.is_minimized());
                };
                let kind = if l.view.servo().is_some() { "servo" } else { "system" };
                l.view.ask(js, move |r| println!("{kind} {r}"));
            }
            _ => platform::test_input(&self.win.window, line),
        }
    }

    // ---- tabs ----------------------------------------------------------

    fn wake(&mut self, id: u64) {
        if self.live.contains_key(&id) {
            return;
        }
        let Some(profile) = self.state.owner(id) else { return };
        let Some(tab) = profile.tab(id) else { return };
        let (url, restore) = (tab.url.clone(), tab.scroll);
        let history = self.saved.remove(&id);
        let pick = if history.is_some() { Pick::System } else { profile.pick(&url) };
        let mut view = None;
        if pick != Pick::System {
            view = self.servo_page(id, &url).map(Page::Servo);
        }
        if view.is_none() {
            let Some(v) = self.system_page(&Arc::new(AtomicU64::new(id)), id) else { return };
            if !history.is_some_and(|h| platform::restore_history(&v, &h)) {
                let _ = v.load_url(&url);
            }
            view = Some(Page::System(v));
        }
        let Some(view) = view else { return };
        self.win.layer = None; // new pages start on top
        let live = Live {
            view,
            spare: None,
            swap: None,
            before: vec![],
            loading: Some(Instant::now()),
            zoom: 1.0,
            restore,
            shown: false,
            playing: false,
            hold: None,
            design: None,
        };
        self.trace(id, &format!("{} {url}", if live.view.servo().is_some() { "servo" } else { "system" }));
        self.live.insert(id, live);
        self.race(id, &url);
    }

    /// A page in the system's engine, for the tab `id`. Its events name the
    /// tab in `slot`.
    fn system_page(&mut self, slot: &Arc<AtomicU64>, id: u64) -> Option<WebView> {
        let profile = self.state.owner(id)?;
        let (store, key) = (profile.store, profile.crypto_key);
        let p = || (self.proxy.clone(), slot.clone());
        let (title, load, open, started, page) = (p(), p(), p(), p(), p());
        let done = self.proxy.clone();
        // Windows blocks for the whole engine, macOS page by page.
        let block = if cfg!(windows) { self.block } else { profile.settings.block_ads };
        let dir = self.download_dir();
        let tab = |s: &Arc<AtomicU64>| s.load(Ordering::Relaxed);
        let b = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_visible(false)
            .with_focused(false)
            .with_back_forward_navigation_gestures(true)
            .with_clipboard(true)
            .with_autoplay(false)
            .with_devtools(true)
            .with_navigation_handler(|u| {
                ["http://", "https://", "about:", "blob:", "data:", "file://", "webkit-extension://", "safari-web-extension://", "chrome-extension://"]
                    .iter()
                    .any(|s| u.starts_with(s))
            })
            .with_document_title_changed_handler(move |t| drop(title.0.send_event(Ev::Title(tab(&title.1), t))))
            .with_on_page_load_handler(move |e, u| {
                drop(load.0.send_event(Ev::Load(tab(&load.1), matches!(e, PageLoadEvent::Finished), u)));
            })
            .with_new_window_req_handler(move |u, f| {
                // Sized popups are mostly sign-in windows that must stay
                // connected to the page that opened them.
                if f.size.is_some() {
                    return NewWindowResponse::Allow;
                }
                let _ = open.0.send_event(Ev::OpenFrom(tab(&open.1), u));
                NewWindowResponse::Deny
            })
            .with_download_started_handler(move |u, path| {
                let id = tab(&started.1);
                if id & SPARE != 0 {
                    return false;
                }
                let name = path.file_name().map_or("download".into(), |n| n.to_string_lossy().into_owned());
                let _ = fs::create_dir_all(&dir);
                *path = downloads::free_path(&dir, &name);
                let _ = started.0.send_event(Ev::FileStarted(id, u, path.clone()));
                true
            })
            .with_download_completed_handler(move |u, path, ok| drop(done.send_event(Ev::FileDone(u, path, ok))));
        let b = b
            .with_initialization_script_for_main_only(format!("{PAGE_JS}{}", platform::KEYS_JS).replace("__TOKEN__", &self.token), true)
            .with_ipc_handler(move |r| drop(page.0.send_event(Ev::Page(tab(&page.1), r.into_body()))));
        let crashed = p();
        let b = platform::tab_options(b, store, block, move || drop(crashed.0.send_event(Ev::Crashed(tab(&crashed.1)))));
        let view = b.build_as_child(&self.win.window).inspect_err(|e| eprintln!("could not open tab: {e}")).ok()?;
        platform::use_crypto_key(&view, key);
        platform::set_blocking(&view, block);
        webext::page(store, slot, &view);
        if self.quiet {
            platform::keep_drawing(&view);
        }
        Some(view)
    }

    // ---- Servo ---------------------------------------------------------

    /// The profile's Servo, started if it is not running.
    fn engine(&mut self, profile: u64) -> Option<Rc<servo::Link>> {
        if let Some((_, l)) = self.engines.get(&profile) {
            return Some(l.clone());
        }
        let p = self.state.profile(profile)?;
        self.starts += 1;
        let (start, proxy) = (self.starts, self.proxy.clone());
        let link = servo::start(&servo_data(&self.data, p.store), move |v| drop(proxy.send_event(Ev::Servo(profile, start, v))))?;
        link.set_away(&p.away());
        self.engines.insert(profile, (start, link.clone()));
        Some(link)
    }

    fn servo_page(&mut self, id: u64, url: &str) -> Option<servo::View> {
        let profile = self.state.owner(id)?;
        let (pid, block) = (profile.id, profile.settings.block_ads);
        let link = self.engine(pid)?;
        let dark = self.win.window.theme() == tao::window::Theme::Dark;
        let script = format!("{ENGINE_JS}{PAGE_JS}").replace("__TOKEN__", &self.token);
        let hosts: Vec<&str> = blocked_hosts().filter(|_| block).collect();
        servo::View::new(&link, id, &self.win.window, url, dark, &script, &hosts)
    }

    /// Closes the engines of profiles that have no page left in Servo, which
    /// gives their memory back.
    fn stop_engines(&mut self) {
        let used: Vec<u64> =
            self.live.iter().filter(|(_, l)| l.view.servo().is_some()).filter_map(|(id, _)| Some(self.state.owner(*id)?.id)).collect();
        self.engines.retain(|p, _| used.contains(p));
    }

    /// The first time a site is opened both engines load it, so that whichever
    /// is needed is there at once. After that the answer is known.
    fn race(&mut self, id: u64, url: &str) {
        let ready = self.live.get(&id).is_some_and(|l| l.view.servo().is_some() && l.spare.is_none() && l.swap.is_none());
        let unknown = self.state.owner(id).is_some_and(|p| p.pick(url) == Pick::Unknown);
        if ready && unknown && safe_to_load_twice(url) {
            self.make_spare(id, url, true);
        }
    }

    fn make_spare(&mut self, id: u64, url: &str, load: bool) {
        let slot = Arc::new(AtomicU64::new(id | SPARE));
        let Some(view) = self.system_page(&slot, id) else { return };
        let Some(l) = self.live.get_mut(&id) else { return };
        if let Some(s) = l.view.servo() {
            s.cover(&view);
        }
        let _ = view.set_visible(l.shown);
        if load {
            let _ = view.load_url(url);
        }
        l.spare = Some(Spare { view, slot, url: url.into(), title: None, painted: false, done: false, since: Instant::now() });
        self.show();
    }

    /// Notes how a site did in Servo.
    fn judge(&mut self, id: u64, url: &str, bad: Option<&str>, chosen: bool) {
        let (Some(host), Some(p)) = (state::host(url), self.state.owner_mut(id)) else { return };
        if p.sites.get(&host).is_some_and(|s| s.chosen) && !chosen {
            return;
        }
        let site = Site { servo: servo::VERSION.into(), bad: bad.map(Into::into), chosen };
        if p.sites.get(&host) == Some(&site) {
            return;
        }
        p.sites.insert(host, site);
        if let Some((_, l)) = self.engines.get(&p.id) {
            l.set_away(&p.away());
        }
        self.changed();
    }

    /// Says what happened, in the quiet mode used for testing.
    fn trace(&self, id: u64, what: &str) {
        if self.quiet {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
            eprintln!("{t} {id} {what}");
        }
    }

    /// Hands a page from Servo to the system's engine. What Servo last drew
    /// stays on screen until the other one has something to show.
    fn hand_over(&mut self, id: u64, url: &str, after: After) {
        let Some(l) = self.live.get_mut(&id) else { return };
        if let Some((then, _)) = &mut l.swap {
            if after != After::Nothing {
                *then = after;
            }
            return;
        }
        if l.view.servo().is_none() {
            return;
        }
        l.swap = Some((after, Instant::now()));
        self.trace(id, &format!("swap {url}"));
        let Some(l) = self.live.get_mut(&id) else { return };
        let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/') || state::host(a) == state::host(b);
        if l.spare.as_ref().is_some_and(|s| same(&s.url, url)) {
            return self.finish_swap(id, false);
        }
        l.spare = None;
        self.make_spare(id, url, false);
        let Some(v) = self.live.get(&id).and_then(|l| l.view.servo()) else { return };
        let (proxy, url, link) = (self.proxy.clone(), url.to_string(), v.link().clone());
        let stay = v.url() == url;
        v.eval("scrollY", move |y| {
            let y = if stay { y.parse().unwrap_or(0.0) } else { 0.0 };
            let at = url.clone();
            link.cookies(&at, move |c| drop(proxy.send_event(Ev::HandOver(id, url, c, y))));
        });
    }

    /// Shows the system's copy in place of Servo's, once there is one.
    fn finish_swap(&mut self, id: u64, now: bool) {
        let Some(l) = self.live.get_mut(&id) else { return };
        let ready = now || l.spare.as_ref().is_some_and(|s| s.painted || s.done);
        if l.swap.is_none() || !ready {
            return;
        }
        let (Some(spare), Some((after, _))) = (l.spare.take(), l.swap.take()) else { return };
        let focused = l.view.servo().is_some_and(servo::View::focused);
        let mut before = std::mem::take(&mut l.before);
        if let Some(u) = l.view.url().filter(|u| u.starts_with("http") && *u != spare.url) {
            before.push(u);
        }
        spare.slot.store(id, Ordering::Relaxed);
        l.view = Page::System(spare.view);
        l.loading = (!spare.done).then(Instant::now);
        l.view.zoom(l.zoom);
        if focused {
            l.view.focus();
        }
        self.remember_trail(id, before);
        self.stop_engines();
        self.show();
        if let Some(t) = spare.title {
            self.handle(Ev::Title(id, t));
        }
        if spare.done {
            self.handle(Ev::Load(id, true, spare.url));
        }
        self.trace(id, "swapped");
        self.after(id, after);
    }

    fn after(&mut self, id: u64, what: After) {
        let Some(l) = self.live.get(&id) else { return };
        let Some(v) = l.view.system() else { return };
        match what {
            After::Nothing => {}
            After::DevTools => v.open_devtools(),
            After::Print => drop(v.print()),
            After::Find(q, back) => l.view.run(&find_script(&q, back)),
            After::File(url) => l.view.load(&url),
        }
    }

    /// Does something only the system's engine can do to a page.
    fn in_system(&mut self, id: u64, what: After) {
        match self.live_url(id) {
            Some(url) if self.live.get(&id).is_some_and(|l| l.view.servo().is_some()) => self.hand_over(id, &url, what),
            _ => self.after(id, what),
        }
    }

    /// Adds to the pages a tab can go back to.
    fn remember_trail(&mut self, id: u64, more: Vec<String>) {
        if !more.is_empty() {
            let t = self.trail.entry(id).or_default();
            t.extend(more);
            let extra = t.len().saturating_sub(50);
            t.drain(..extra);
        }
    }

    fn back(&mut self, id: u64) {
        let Some(l) = self.live.get(&id) else { return };
        let more = match &l.view {
            Page::System(v) => platform::can_go_back(v),
            Page::Servo(_) => !l.before.is_empty(),
        };
        if more {
            return l.view.back();
        }
        if let Some(url) = self.trail.get_mut(&id).and_then(Vec::pop) {
            self.go(id, &url);
        }
    }

    /// Loads a page into a tab that is awake, in the engine it belongs in.
    fn load(&mut self, id: u64, url: &str) {
        let pick = self.state.owner(id).map_or(Pick::System, |p| p.pick(url));
        let Some(l) = self.live.get_mut(&id) else { return };
        if (pick == Pick::System) == l.view.system().is_some() && l.swap.is_none() {
            l.loading = Some(Instant::now());
            l.restore = 0.0;
            l.spare = None;
            l.view.load(url);
            return self.race(id, url);
        }
        let mut before = std::mem::take(&mut l.before);
        before.extend(l.view.url().filter(|u| u.starts_with("http") && u != url));
        self.live.remove(&id);
        self.remember_trail(id, before);
        self.wake(id);
        self.show();
        self.stop_engines();
    }

    /// Picks the other engine for this site, for good.
    fn switch_engine(&mut self, id: u64) {
        if !self.state.cur().settings.servo {
            return self.command("settings"); // where Servo is turned on
        }
        let Some(url) = self.live_url(id) else { return };
        if self.live.get(&id).is_some_and(|l| l.view.servo().is_some()) {
            self.judge(id, &url, Some("chosen"), true);
            return self.hand_over(id, &url, After::Nothing);
        }
        self.judge(id, &url, None, true);
        self.load(id, &url);
        self.focus_page();
    }

    /// Something Servo said, from the start of it numbered `start`.
    fn on_servo(&mut self, profile: u64, start: u64, v: &Value) {
        if !self.engines.get(&profile).is_some_and(|(s, _)| *s == start) {
            return;
        }
        match v["on"].as_str().unwrap_or("") {
            "result" => {
                let link = self.engines[&profile].1.clone();
                return link.on_result(v);
            }
            "gone" => return self.servo_gone(profile),
            _ => {}
        }
        let Some(id) = v["id"].as_u64() else { return };
        let (url, text) = (v["url"].as_str().unwrap_or("").to_string(), v["text"].as_str().unwrap_or(""));
        let seen = self.on_screen().contains(&id);
        let Some(l) = self.live.get_mut(&id) else { return };
        let Some(view) = l.view.servo() else { return };
        let here = view.url();
        match v["on"].as_str().unwrap_or("") {
            "title" => self.handle(Ev::Title(id, v["title"].as_str().unwrap_or("").into())),
            "load" if v["done"] == true => self.handle(Ev::Load(id, true, url)),
            "load" => {
                self.handle(Ev::Load(id, false, url.clone()));
                self.race(id, &url);
            }
            "new" => self.handle(Ev::OpenFrom(id, url)),
            "history" => l.before = v["before"].as_array().into_iter().flatten().filter_map(|u| u.as_str().map(Into::into)).collect(),
            "closed" => self.close(id),
            "fullscreen" if seen => self.command(if v["full"] == true { "fullscreen-on" } else { "fullscreen-off" }),
            "media" => self.failed(id, &here, "video"),
            "crash" => self.failed(id, &here, "crash"),
            "away" => self.hand_over(id, &url, After::Nothing),
            "file" => self.hand_over(id, &here, After::File(url)),
            "note" => {
                let note = text.strip_prefix(self.token.as_str()).unwrap_or("");
                if let Some(why) = note.strip_prefix("fail:") {
                    let why = why.to_string();
                    self.failed(id, &here, &why);
                } else if let Some(file) = note.strip_prefix("file:") {
                    let file = file.to_string();
                    self.hand_over(id, &here, After::File(file));
                } else if note == "fine" {
                    if l.swap.is_none() {
                        l.spare = None;
                        self.judge(id, &here, None, false);
                    }
                } else {
                    self.on_page(id, text);
                }
            }
            _ => view.on(v, self.quiet),
        }
    }

    fn failed(&mut self, id: u64, url: &str, why: &str) {
        let chosen = |p: &state::Profile| state::host(url).and_then(|h| p.sites.get(&h)).is_some_and(|s| s.chosen && s.bad.is_none());
        if why != "crash" && self.state.owner(id).is_some_and(chosen) {
            return; // the person wants Servo here
        }
        self.trace(id, &format!("failed {why}"));
        self.judge(id, url, Some(why), false);
        self.hand_over(id, url, After::Nothing);
    }

    /// Servo itself stopped. Its pages on screen move over, the rest sleep.
    fn servo_gone(&mut self, profile: u64) {
        self.engines.remove(&profile);
        let seen = self.on_screen();
        let Some(p) = self.state.profile(profile) else { return };
        let mine: Vec<u64> = p.tabs.iter().map(|t| t.id).filter(|t| self.live.get(t).is_some_and(|l| l.view.servo().is_some())).collect();
        for id in mine {
            if let Some(url) = self.live_url(id).filter(|_| seen.contains(&id)) {
                self.judge(id, &url, Some("crash"), false);
            }
            self.sleep(id);
        }
        self.show();
    }

    /// Events of a page that is still behind another.
    fn on_spare(&mut self, e: Ev) {
        let (Ev::Load(k, ..) | Ev::Title(k, _) | Ev::Page(k, _)) = &e else { return };
        let id = k & !SPARE;
        let painted = format!("{}painted", self.token);
        let Some(s) = self.live.get_mut(&id).and_then(|l| l.spare.as_mut()) else { return };
        match e {
            Ev::Load(_, done, url) if url.starts_with("http") => {
                s.done = done;
                s.url = url;
            }
            Ev::Title(_, t) => s.title = Some(t),
            Ev::Page(_, text) if text == painted => s.painted = true,
            _ => {}
        }
        let Some(p) = self.state.owner(id).map(|p| p.id) else { return };
        self.within(|w| w.profile == p, |app| app.finish_swap(id, false));
    }

    fn check_spares(&mut self) {
        let late = |l: &Live| l.swap.as_ref().is_some_and(|(_, t)| t.elapsed() > SWAP_LIMIT);
        let slow: Vec<u64> = self.live.iter().filter(|(_, l)| late(l)).map(|(id, _)| *id).collect();
        for id in slow {
            let Some(p) = self.state.owner(id).map(|p| p.id) else { continue };
            self.within(|w| w.profile == p, |app| app.finish_swap(id, true));
        }
        for l in self.live.values_mut() {
            if l.swap.is_none() && l.spare.as_ref().is_some_and(|s| s.since.elapsed() > TRIAL) {
                l.spare = None;
            }
        }
    }

    fn sleep(&mut self, id: u64) {
        if let Some(l) = self.live.remove(&id) {
            match &l.view {
                Page::System(v) => drop(platform::save_history(v).and_then(|h| self.saved.insert(id, h))),
                Page::Servo(_) => self.remember_trail(id, l.before),
            }
        }
        self.stop_engines();
        self.asked.remove(&id);
        self.dirty();
    }

    fn check_sleepers(&mut self) {
        let now = Instant::now();
        self.asked.retain(|_, t| now.duration_since(*t) < BUSY_WAIT);
        let ready = |id: &u64| {
            let held = self.live[id].hold.is_some_and(|t| t > now);
            !held && !self.asked.contains_key(id) && !self.waiters.iter().any(|w| w.tab == *id)
        };
        let awake: Vec<u64> = self.live.keys().copied().filter(ready).collect();
        for id in self.state.sleepers(&awake, &self.on_screen_anywhere(), now) {
            self.asked.insert(id, now);
            let proxy = self.proxy.clone();
            self.live[&id].view.ask(BUSY_JS, move |r| {
                let _ = proxy.send_event(Ev::Busy(id, r));
            });
        }
        let mut stale = false;
        for l in self.live.values_mut() {
            if l.loading.is_some_and(|t| now.duration_since(t) > LOAD_LIMIT) {
                l.loading = None;
                stale = true;
            }
        }
        if stale {
            self.dirty();
        }
    }

    /// Keeps the tab a controller is working in awake, and only that one.
    fn hold(&mut self, id: u64) {
        for (i, l) in &mut self.live {
            l.hold = (*i == id).then(|| Instant::now() + HOLD);
        }
    }

    /// Everything the browser is using, page processes included.
    fn memory(&self) -> Value {
        let views = self.live.values().flat_map(|l| l.view.system().into_iter().chain(l.spare.as_ref().map(|s| &s.view)));
        let mut family = platform::family(views.chain(self.wins().map(|w| &w.ui)));
        let servo: Vec<i32> = self.engines.values().map(|(_, l)| l.pid() as i32).collect();
        family.retain(|(p, _)| !servo.contains(p));
        let own: Vec<i32> = self.wins().map(|w| platform::page_pid(&w.ui)).collect();
        let mut titles: HashMap<i32, Vec<&str>> = HashMap::new();
        for t in self.state.profiles.iter().flat_map(|p| &p.tabs) {
            if let Some(v) = self.live.get(&t.id).and_then(|l| l.view.system()) {
                titles.entry(platform::page_pid(v)).or_default().push(t.name.as_ref().unwrap_or(&t.title));
            }
        }
        let mut total = 0;
        let mut parts: Vec<(String, bool, u64)> = vec![];
        for (pid, kind) in family.into_iter().chain(servo.into_iter().map(|p| (p, platform::Kind::Other))) {
            let bytes = platform::footprint(pid);
            total += bytes;
            let tab = titles.get(&pid).map(|t| t.join(", "));
            let name = match (&tab, kind) {
                (Some(t), _) => t.as_str(),
                (None, platform::Kind::App) => "Drift itself",
                (None, platform::Kind::Page) if own.contains(&pid) => "Drift itself",
                (None, platform::Kind::Page) if cfg!(windows) => "Pages and engine",
                (None, platform::Kind::Page) => "Extensions",
                (None, platform::Kind::Graphics) => "Graphics and video",
                (None, platform::Kind::Network) => "Network",
                (None, platform::Kind::Other) => "Other parts",
            };
            match parts.iter_mut().find(|p| p.0 == name && p.1 == tab.is_some()) {
                Some(p) => p.2 += bytes,
                None => parts.push((name.into(), tab.is_some(), bytes)),
            }
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.2));
        let parts: Vec<Value> = parts.into_iter().map(|(name, tab, b)| json!({ "name": name, "tab": tab, "mb": b >> 20 })).collect();
        json!({ "total": total >> 20, "parts": parts })
    }

    /// Wakes the tabs on screen, hides the rest and puts each in its place.
    fn show(&mut self) {
        let visible = self.on_screen();
        for id in &visible {
            self.wake(*id);
        }
        let size = self.win.window.inner_size().to_logical::<f64>(self.win.window.scale_factor());
        let profile = self.state.cur();
        let s = &profile.settings;
        // Collapsed, the page keeps its place and the sidebar comes over it.
        let mut area = (if s.collapsed() { GAP } else { s.sidebar_width }, GAP, 0.0, 0.0);
        area.2 = (size.width - area.0 - GAP).max(1.0);
        area.3 = (size.height - 2.0 * GAP).max(1.0);
        if s.top_tabs {
            area = (0.0, TOP, size.width, (size.height - TOP).max(1.0));
        }
        let corner = if self.win.page_fullscreen || s.top_tabs { 0.0 } else { 10.0 };
        if self.win.page_fullscreen {
            area = (0.0, 0.0, size.width, size.height);
        }
        let (x, y, w, h) = area;
        let rows = s.split_rows;
        let panes = visible.iter().filter(|v| Some(**v) != self.win.glance).count().max(1) as f64;
        let (pw, ph) = if rows { (w, (h - GAP * (panes - 1.0)) / panes) } else { ((w - GAP * (panes - 1.0)) / panes, h) };
        let place = |i: usize, glance: bool| match (glance, rows) {
            (true, _) => (x + w * 0.07, y + 20.0, w * 0.86, h - 40.0),
            (_, true) => (x, y + i as f64 * (ph + GAP), pw, ph),
            _ => (x + i as f64 * (pw + GAP), y, pw, ph),
        };
        for (id, l) in self.live.iter_mut().filter(|l| profile.tab(*l.0).is_some()) {
            let slot = visible.iter().position(|v| v == id).filter(|_| !self.win.overlay);
            if let Some(i) = slot {
                let (x, y, w, h) = place(i, self.win.glance == Some(*id));
                let (mut x, mut w, h, mut corner) = (x, w.max(1.0), h.max(1.0), corner);
                if let Some(want) = l.design.as_ref().and_then(|d| d.width).map(|want| want * l.zoom).filter(|want| *want < w) {
                    (x, w, corner) = ((x + (w - want) / 2.0).round(), want, 10.0);
                }
                let scale = self.win.window.scale_factor();
                l.view.place((x, y, w, h), corner, scale);
                if let Some(s) = &l.spare {
                    page::place(&s.view, (x, y, w, h), corner, scale);
                }
            }
            let behind = self.win.glance.is_some_and(|g| g != *id);
            l.view.dim(corner, behind);
            let shown = slot.is_some() && !(cfg!(windows) && behind);
            if l.shown != shown {
                l.shown = shown;
                l.view.show(shown);
                if let Some(s) = &l.spare {
                    let _ = s.view.set_visible(shown);
                }
            }
        }
        if let Some(p) = self.state.profile(self.win.profile)
            && let Some(v) = p.active.and_then(|id| self.live.get(&id)).and_then(|l| l.view.system())
        {
            webext::front(p.store, v);
        }
        self.place_ui();
        self.changed();
    }

    /// Puts the interface below the pages, filling the window, or above them:
    /// as a sliding sidebar, or for as long as a menu hangs over the page.
    fn place_ui(&mut self) {
        let scale = self.win.window.scale_factor();
        let size = self.win.window.inner_size().to_logical::<f64>(scale);
        let s = &self.state.cur().settings;
        let (collapsed, width) = (s.collapsed(), s.sidebar_width);
        let w = &mut self.win;
        let pages = !w.overlay && !w.page_fullscreen;
        let float = collapsed && pages && (w.panel > 0.0 || w.slide.is_some());
        let menu = w.menu.filter(|_| s.top_tabs && pages);
        let gliding = platform::GLIDES && w.slide.is_some();
        let x = if float && !gliding { ((w.panel - 1.0) * width).round() } else { 0.0 };
        let wide = if float { width } else { size.width };
        let _ = w.ui.set_bounds(Rect { position: LogicalPosition::new(x, 0.0).into(), size: LogicalSize::new(wide, size.height).into() });
        if w.slide.is_none() {
            platform::glide_end(&w.ui, &w.window);
        }
        let layer = (float || menu.is_some(), menu);
        if w.layer != Some(layer) {
            w.layer = Some(layer);
            platform::cut_out(&w.ui, menu.map(|m| [[0.0, 0.0, size.width, TOP], m]), scale);
            platform::raise(&w.ui, layer.0, float);
        }
        let docked = !collapsed || w.overlay && w.reveal;
        platform::window_buttons(&w.window, (docked || float) && !w.page_fullscreen, x);
    }

    /// Slides the collapsed sidebar in or out; `still` skips the movement.
    fn set_reveal(&mut self, on: bool, still: bool) {
        self.win.reveal = on;
        let to = if on { 1.0 } else { 0.0 };
        if still || self.win.overlay {
            self.win.panel = to;
            self.win.slide = None;
            self.end_slide();
        } else {
            let now = Instant::now();
            // It may be turning back halfway.
            if let Some(s) = &self.win.slide {
                self.win.panel = s.at(now).0;
            }
            let s = Slide { start: now, from: self.win.panel, to };
            let (width, left) = (self.state.cur().settings.sidebar_width, s.left(now).as_secs_f64());
            platform::glide(&self.win.ui, &self.win.window, (s.from - 1.0) * width, (to - 1.0) * width, left);
            self.win.slide = Some(s);
        }
        self.show();
    }

    fn step_slide(&mut self) {
        let Some(s) = &self.win.slide else { return };
        let (at, done) = s.at(Instant::now());
        if done || !platform::GLIDES {
            self.win.panel = at;
        }
        if done {
            self.win.slide = None;
            self.win.settle = SETTLE;
            self.end_slide();
        } else if !platform::GLIDES {
            self.place_ui();
        }
    }

    fn end_slide(&mut self) {
        if self.win.docking && self.win.reveal {
            self.win.docking = false;
            self.win.reveal = false;
            self.win.panel = 0.0;
            self.state.cur_mut().settings.compact = false;
        }
        self.show();
        // The pointer may have come and gone while the sidebar was moving.
        if self.win.reveal {
            let _ = self.win.ui.evaluate_script("arrived()");
        }
    }

    fn seen_in(&self, w: &Win) -> Vec<u64> {
        let Some(p) = self.state.profile(w.profile).filter(|_| !w.away && !self.picking) else { return vec![] };
        p.visible().into_iter().chain(w.glance).collect()
    }

    fn on_screen(&self) -> Vec<u64> {
        self.seen_in(&self.win)
    }

    fn on_screen_anywhere(&self) -> Vec<u64> {
        self.wins().flat_map(|w| self.seen_in(w)).collect()
    }

    /// Drops the preview, or keeps it as a normal tab.
    fn end_glance(&mut self, keep: bool) {
        let Some(id) = self.win.glance.take() else { return };
        if !keep {
            if let Some(p) = self.state.owner_mut(id) {
                p.tabs.retain(|t| t.id != id);
            }
            self.live.remove(&id);
            self.trail.remove(&id);
            self.stop_engines();
        }
        self.changed();
    }

    fn focus_page(&self) {
        if let Some(l) = self.state.cur().active.and_then(|id| self.live.get(&id)) {
            l.view.focus();
        }
    }

    fn activate(&mut self, id: u64) {
        self.end_glance(self.win.glance == Some(id));
        self.state.cur_mut().activate(id);
        self.win.overlay = false;
        self.show();
        self.focus_page();
    }

    fn close(&mut self, id: u64) {
        if self.win.glance == Some(id) {
            self.end_glance(false);
            return self.show();
        }
        if let Some(p) = self.state.owner_mut(id) {
            p.close(id);
        }
        self.sleep(id);
        self.saved.remove(&id);
        self.trail.remove(&id);
        self.waiters.retain(|w| w.tab != id);
        self.show();
    }

    fn go(&mut self, id: u64, url: &str) {
        if let Some(t) = self.state.tab_mut(id) {
            t.url = url.into();
            t.scroll = 0.0;
        }
        self.saved.remove(&id);
        if self.live.contains_key(&id) {
            self.load(id, url);
        } else {
            self.wake(id);
        }
        self.changed();
    }

    fn open(&mut self, input: &str, new: bool) {
        let here = self.state.cur();
        let Some(url) = state::resolve(input, &here.settings.search) else { return };
        if let Some(id) = here.active.filter(|_| !new) {
            self.go(id, &url);
            return self.activate(id);
        }
        let here = here.id;
        let to = self.state.route(&url).unwrap_or(here);
        let Some(id) = self.state.add_tab(to, &url) else { return };
        if to == here {
            return self.activate(id);
        }
        if let Some(p) = self.state.profile_mut(to) {
            p.activate(id);
        }
        self.win.overlay = false;
        self.show();
        self.within(|w| w.profile == to, |app| app.show());
        self.go_to_profile(to);
    }

    /// Back to a resting place after the layout changed.
    fn relayout(&mut self) {
        let w = &mut self.win;
        (w.reveal, w.panel, w.slide, w.docking, w.menu, w.settle) = (false, 0.0, None, false, None, SETTLE);
        self.show();
    }

    fn command(&mut self, name: &str) {
        if self.picking {
            if matches!(name, "close-tab" | "close-window") {
                self.close_window();
            }
            return;
        }
        let active = self.state.cur().active;
        let ask_ui = |app: &mut Self, what: &str| {
            let _ = app.win.ui.focus();
            let _ = app.win.ui.evaluate_script(&format!("ask({})", json!(what)));
        };
        match name {
            "new-tab" | "focus-url" | "find" | "downloads" | "settings" | "library" | "boost" | "mods" => {
                if self.state.cur().settings.collapsed() && name == "find" {
                    self.set_reveal(true, false);
                }
                ask_ui(self, name)
            }
            "close-tab" => {
                if let Some(id) = active {
                    self.close(id);
                    self.focus_page();
                }
            }
            "reopen" => {
                if let Some(t) = self.state.cur_mut().closed.pop() {
                    let id = t.id;
                    self.state.cur_mut().tabs.push(t);
                    self.activate(id);
                }
            }
            "next-tab" | "prev-tab" => {
                self.state.cur_mut().step(if name == "next-tab" { 1 } else { -1 });
                if let Some(id) = self.state.cur().active {
                    self.activate(id);
                }
            }
            "duplicate" => {
                if let Some(id) = active {
                    self.on_ui(Ui::Duplicate { id });
                }
            }
            "copy-url" => {
                if let Some(u) = active.and_then(|id| self.live_url(id)) {
                    self.on_ui(Ui::Copy { text: u });
                }
            }
            "next-profile" | "prev-profile" => {
                let all = &self.state.profiles;
                let by = if name == "next-profile" { 1 } else { all.len() - 1 };
                let at = all.iter().position(|p| p.id == self.state.current).unwrap_or(0);
                let id = all[(at + by) % all.len()].id;
                self.on_ui(Ui::ProfileSwitch { id });
            }
            "split-layout" => {
                self.state.cur_mut().settings.split_rows ^= true;
                self.show();
            }
            "mods-off" => self.mods_off(),
            "zap" => {
                if let Some(l) = active.and_then(|id| self.live.get(&id)) {
                    if self.win.zapping.take() == active {
                        l.view.run("window.__driftZap?.()");
                    } else {
                        self.win.zapping = active;
                        l.view.run(ZAP_JS);
                    }
                    l.view.focus();
                }
            }
            "design" => {
                let Some(id) = active else { return };
                if self.live.get(&id).is_some_and(|l| l.design.is_some()) { self.end_design(id) } else { self.design(id, "") }
            }
            "design-check" => active.into_iter().for_each(|id| self.design(id, "__driftTools.report()")),
            "pick-color" => active.into_iter().for_each(|id| self.design(id, "__driftTools.pick()")),
            _ if name.starts_with("width-") => {
                if let Some(id) = active {
                    self.design(id, "");
                    self.hold_width(id, name[6..].parse().unwrap_or(0.0));
                }
            }
            "layout" => {
                self.state.cur_mut().settings.top_tabs ^= true;
                self.relayout();
            }
            "close-window" => self.close_window(),
            "engine" => active.into_iter().for_each(|id| self.switch_engine(id)),
            "back" => active.into_iter().for_each(|id| self.back(id)),
            "devtools" => active.into_iter().for_each(|id| self.in_system(id, After::DevTools)),
            "print" => active.into_iter().for_each(|id| self.in_system(id, After::Print)),
            "compact" if self.state.cur().settings.top_tabs => {}
            "compact" => {
                // The page takes its new size once, and the sidebar slides
                // over it, so the page is not laid out again on every frame.
                if self.state.cur().settings.compact && !self.win.docking {
                    self.win.docking = true;
                    self.set_reveal(true, self.win.overlay);
                } else {
                    if !self.win.docking {
                        self.state.cur_mut().settings.compact = true;
                        self.win.panel = 1.0;
                    }
                    self.win.docking = false;
                    self.set_reveal(false, self.win.overlay);
                }
            }
            "fullscreen-on" | "fullscreen-off" => {
                self.win.page_fullscreen = name == "fullscreen-on";
                self.win.window.set_fullscreen(self.win.page_fullscreen.then_some(Fullscreen::Borderless(None)));
                self.show();
            }
            _ => {
                let Some(l) = active.and_then(|id| self.live.get_mut(&id)) else { return };
                let zoom = |l: &mut Live, z: f64| {
                    l.zoom = z.clamp(0.3, 3.0);
                    l.view.zoom(l.zoom);
                };
                match name {
                    "forward" => l.view.forward(),
                    "reload" => l.view.reload(),
                    "zoom-in" => zoom(l, l.zoom * 1.1),
                    "zoom-out" => zoom(l, l.zoom / 1.1),
                    "zoom-reset" => zoom(l, 1.0),
                    _ => {}
                }
                if name.starts_with("zoom") && l.design.as_ref().is_some_and(|d| d.width.is_some()) {
                    self.show();
                }
            }
        }
    }

    // ---- extensions ----------------------------------------------------

    /// Hands a profile's extensions to the engine, with the ad blocker first.
    fn want_extensions(&self, p: &state::Profile) {
        // Windows blocks for the whole engine, macOS profile by profile.
        let block = if cfg!(windows) { self.block } else { p.settings.block_ads };
        let ours = webext::ublock().map(|path| webext::Want {
            key: webext::UBLOCK.into(),
            path,
            on: block,
            popup: "popup-fenix.html".into(),
            options: "dashboard.html".into(),
        });
        let theirs = p.extensions.iter().filter_map(|e| {
            let path = extensions::folder(&self.data, p.id, &e.key)?;
            Some(webext::Want { key: e.key.clone(), path, on: e.on, popup: e.popup.clone(), options: e.options.clone() })
        });
        webext::want(p.store, ours.into_iter().chain(theirs).collect());
    }

    fn get_extension(&mut self, page: String) {
        self.make_offer(move |dir, id| extensions::get(dir, id, &page));
    }

    fn make_offer(&mut self, make: impl FnOnce(&Path, u64) -> Result<extensions::Offer, String> + Send + 'static) {
        let (proxy, id, data) = (self.proxy.clone(), self.state.current, self.data.clone());
        self.offers.remove(&id);
        thread::spawn(move || drop(proxy.send_event(Ev::Offer(id, make(&data, id)))));
    }

    fn end_offer(&mut self, yes: bool) {
        let p = self.state.cur();
        let (id, store) = (p.id, p.store);
        let Some(offer) = self.offers.remove(&id).filter(|_| yes) else { return extensions::decline(&self.data, id) };
        let key = offer.it.key.clone();
        webext::let_go(store, &key);
        let done = extensions::accept(&self.data, id, &key);
        if done.is_ok() {
            let list = &mut self.state.cur_mut().extensions;
            match list.iter_mut().find(|e| e.key == key) {
                Some(old) => *old = offer.it,
                None => list.push(offer.it),
            }
        }
        self.want_extensions(self.state.cur());
        self.tell_ui(id, format!("extDone({})", json!(done.err())));
        self.changed();
    }

    fn on_extension(&mut self, profile: u64, store: [u8; 16], what: webext::Tell) {
        match what {
            webext::Tell::Open { url, front, ticket } => {
                let new = self.state.add_tab(profile, &url);
                if let Some(id) = new {
                    self.within(|w| w.profile == profile, |app| if front { app.activate(id) } else { app.changed() });
                }
                webext::opened(store, ticket, new);
            }
            #[cfg(target_os = "macos")]
            webext::Tell::Activate(id) => {
                if self.state.owner(id).is_some_and(|p| p.id == profile) {
                    self.within(|w| w.profile == profile, |app| app.activate(id));
                }
            }
            #[cfg(target_os = "macos")]
            webext::Tell::Close(id) => {
                if self.state.owner(id).is_some_and(|p| p.id == profile) {
                    self.within(|w| w.profile == profile, |app| app.close(id));
                }
            }
            #[cfg(target_os = "macos")]
            webext::Tell::Ask { key, what, ticket } => {
                let name = self.state.profile(profile).and_then(|p| p.extensions.iter().find(|e| e.key == key)).map(|e| e.name.clone());
                let v = json!({ "ticket": ticket, "name": name.unwrap_or("An extension".into()), "what": what });
                self.tell_ui(profile, format!("extAsk({v})"));
            }
            webext::Tell::Changed => self.within(|w| w.profile == profile, Self::changed),
        }
    }

    // ---- wallpaper -----------------------------------------------------

    fn make_wallpaper(&self, [credit, source]: [String; 2], make: impl FnOnce(&Path, u64) -> Result<String, String> + Send + 'static) {
        let (proxy, id, data) = (self.proxy.clone(), self.state.current, self.data.clone());
        thread::spawn(move || {
            let made = make(&data, id).map(|name| [name, credit, source]);
            let _ = proxy.send_event(Ev::Wallpaper(id, made));
        });
    }

    fn set_wallpaper(&mut self, profile: u64, [name, credit, source]: [String; 3]) {
        let Some(p) = self.state.profile_mut(profile) else {
            // Deleted while the picture was on its way.
            wallpaper::file(&self.data, &name).into_iter().for_each(|f| drop(fs::remove_file(f)));
            return;
        };
        let s = &mut p.settings;
        let old = std::mem::replace(&mut s.wallpaper, name);
        (s.wallpaper_credit, s.wallpaper_source) = (credit, source);
        if old != s.wallpaper
            && let Some(f) = wallpaper::file(&self.data, &old)
        {
            let _ = fs::remove_file(f);
        }
        self.within(|w| w.profile == profile, Self::changed);
    }

    /// Hands the interface of a profile's window something to show.
    fn tell_ui(&mut self, profile: u64, js: String) {
        self.within(|w| w.profile == profile, |app| drop(app.win.ui.evaluate_script(&js)));
    }

    // ---- frontend tools ------------------------------------------------

    /// Opens the frontend tools on a page, then runs `then` with them.
    fn design(&mut self, id: u64, then: &str) {
        let Some(l) = self.live.get_mut(&id) else { return };
        l.design.get_or_insert_with(|| Design { modes: if then.is_empty() { "measure".into() } else { String::new() }, width: None });
        l.draw_design();
        l.view.run(then);
        l.view.focus();
    }

    fn end_design(&mut self, id: u64) {
        let Some(l) = self.live.get_mut(&id) else { return };
        l.design = None;
        l.view.run("window.__driftTools?.close()");
        self.show();
    }

    /// Shows a page as wide as a phone or tablet would. 0 uses all the room.
    fn hold_width(&mut self, id: u64, to: f64) {
        if let Some(l) = self.live.get_mut(&id)
            && let Some(d) = &mut l.design
        {
            d.width = (200.0..=4000.0).contains(&to).then_some(to);
            l.draw_design();
            self.show();
        }
    }

    /// What the tools in a page ask for. The page itself can send these too,
    /// so they only count while the tools are open, and can do no harm.
    fn on_design(&mut self, id: u64, what: &str) {
        let Some(d) = self.live.get_mut(&id).and_then(|l| l.design.as_mut()) else { return };
        match what.split_once(':').unwrap_or((what, "")) {
            ("close", _) => self.end_design(id),
            ("width", to) => self.hold_width(id, to.parse().unwrap_or(0.0)),
            ("modes", m) if m.len() < 60 && m.chars().all(|c| c.is_ascii_alphanumeric() || c == ',') => d.modes = m.into(),
            ("copy", text) if text.len() < 160 && !text.chars().any(char::is_control) => self.on_ui(Ui::Copy { text: text.into() }),
            ("pick", _) => {
                let proxy = self.proxy.clone();
                platform::pick_color(move |hex| drop(proxy.send_event(Ev::Picked(id, hex))));
            }
            _ => {}
        }
    }

    // ---- sidebar -------------------------------------------------------

    fn render(&mut self) {
        self.win.ui_dirty = false;
        if !self.win.ui_ready {
            return;
        }
        let p = self.state.cur();
        let url = p.active.and_then(|id| p.tab(id)).map_or("", |t| &t.url);
        let listed = p.tabs.iter().filter(|t| self.win.glance != Some(t.id));
        let order: Vec<u64> = listed.clone().map(|t| t.id).collect();
        let tabs: HashMap<u64, Value> = listed
            .map(|t| {
                let v = json!({
                "id": t.id, "url": t.url, "title": t.name.as_ref().unwrap_or(&t.title), "named": t.name.is_some(),
                "pinned": t.pinned, "strayed": t.home.as_ref().is_some_and(|h| *h != t.url), "folder": t.folder,
                "awake": self.live.contains_key(&t.id),
                "loading": self.live.get(&t.id).is_some_and(|l| l.loading.is_some()),
                });
                (t.id, v)
            })
            .collect();
        let changed: Vec<&Value> = tabs.iter().filter(|(id, v)| self.win.sent.get(id) != Some(v)).map(|(_, v)| v).collect();
        let view = json!({
            "os": env::consts::OS,
            "order": order,
            "tabs": changed,
            "active": p.active, "split": p.split, "url": url,
            "video": downloads::is_video_page(url),
            "bookmarked": p.bookmarks.iter().any(|b| b.url == url),
            "bookmarks": p.bookmarks,
            "folders": p.folders,
            "folderColors": state::FOLDER_COLORS,
            "glance": self.win.glance.and_then(|id| p.tab(id)).map(|t| json!({ "id": t.id, "url": t.url, "title": t.title })),
            "extensions": p.extensions.iter().map(|e| {
                let mut v = json!(e);
                v["trouble"] = json!(webext::trouble(p.store, &e.key));
                v
            }).collect::<Vec<_>>(),
            "store": extensions::store_page(url).map(|s| match s {
                extensions::Source::Chrome(id) => p.extensions.iter().any(|e| e.key == id),
                extensions::Source::Firefox(name) => p.extensions.iter().any(|e| e.source.ends_with(&format!("/addon/{name}/"))),
            }),
            "media": p.tabs.iter()
                .filter(|t| self.live.get(&t.id).is_some_and(|l| l.playing && !l.shown))
                .map(|t| json!({ "id": t.id, "title": t.title })).collect::<Vec<_>>(),
            "boost": p.boost(url), "routes": self.state.routes,
            "profiles": self.state.profiles.iter().map(|p| json!({
                "id": p.id, "name": p.name, "color": p.color, "control": p.control, "tabs": p.tabs.len(), "open": self.wins().any(|w| w.profile == p.id),
            })).collect::<Vec<_>>(),
            "current": self.state.current,
            "settings": p.settings,
            "engine": p.active.and_then(|id| self.live.get(&id)).map(|l| if l.view.servo().is_some() { "servo" } else { "system" }),
            "servo": servo::VERSION,
            "awake": p.tabs.iter().filter(|t| self.live.contains_key(&t.id)).count(),
            "picking": self.picking,
            "app": { "ask_profile": self.state.ask_profile, "light": self.state.light, "show_memory": self.state.show_memory },
            "hidden": p.settings.collapsed() && !self.win.reveal && self.win.overlay,
            "revealed": self.win.reveal,
            "controlled": self.win.controlled.is_some(),
            "downloads": self.downloads.iter().filter(|d| d.profile == p.id).collect::<Vec<_>>(),
            "downloadDir": self.download_dir(),
            "tools": { "ready": self.tools.ready(), "ffmpeg": self.tools.ffmpeg.is_some(), "busy": self.tools_busy, "error": self.tools_error },
            "exe": env::current_exe().unwrap_or_default(),
        });
        let _ = self.win.ui.evaluate_script(&format!("render({view})"));
        self.win.sent = tabs;
    }

    fn on_ui(&mut self, m: Ui) {
        match m {
            Ui::Ready => {
                mark("interface ready");
                self.win.ui_ready = true;
                self.win.sent.clear();
                self.win.menu = None;
                self.win.mod_keys.clear();
                self.start_mods();
                self.show();
                if self.picking {
                    let _ = self.win.ui.focus();
                }
            }
            Ui::Drag => drop(self.win.window.drag_window()),
            Ui::Resize { dir } => {
                let d = match dir.as_str() {
                    "n" => ResizeDirection::North,
                    "s" => ResizeDirection::South,
                    "e" => ResizeDirection::East,
                    "w" => ResizeDirection::West,
                    "ne" => ResizeDirection::NorthEast,
                    "nw" => ResizeDirection::NorthWest,
                    "se" => ResizeDirection::SouthEast,
                    _ => ResizeDirection::SouthWest,
                };
                let _ = self.win.window.drag_resize_window(d);
            }
            Ui::Window { op } => match op.as_str() {
                "min" => self.win.window.set_minimized(true),
                "max" => self.win.window.set_maximized(!self.win.window.is_maximized()),
                _ => self.close_window(),
            },
            Ui::Sidebar { width } => {
                self.state.cur_mut().settings.sidebar_width = width.clamp(190.0, 420.0);
                self.show();
            }
            Ui::Reveal { on, still } => {
                if self.state.cur().settings.collapsed() && !self.win.docking && on != self.win.reveal {
                    self.set_reveal(on, still);
                }
            }
            Ui::Tint { rgb: [r, g, b] } => self.win.window.set_background_color(Some((r, g, b, 255))),
            Ui::ExtGet => {
                if let Some(url) = self.state.cur().active.and_then(|id| self.live_url(id)) {
                    self.get_extension(url);
                }
            }
            Ui::ExtFile { data } => self
                .make_offer(move |dir, id| extensions::offer(dir, id, &wallpaper::decode(&data).unwrap_or_default(), None, String::new())),
            Ui::ExtAdd { yes } => self.end_offer(yes),
            Ui::ExtSwitch { key, on } => {
                self.state.cur_mut().extensions.iter_mut().filter(|e| e.key == key).for_each(|e| e.on = on);
                self.want_extensions(self.state.cur());
                self.changed();
            }
            Ui::ExtRemove { key } => {
                let p = self.state.cur_mut();
                p.extensions.retain(|e| e.key != key);
                let (id, store) = (p.id, p.store);
                webext::erase(store, &key);
                webext::let_go(store, &key);
                extensions::remove(&self.data, id, &key);
                self.changed();
            }
            Ui::ExtUpdate { key } => {
                if let Some(url) = self.state.cur().extensions.iter().find(|e| e.key == key).map(|e| e.source.clone()) {
                    self.get_extension(url);
                }
            }
            Ui::ExtClick { key, rect } => {
                let p = self.state.cur();
                let key = if key.is_empty() { webext::UBLOCK } else { &key };
                if let Some(v) = p.active.and_then(|id| self.live.get(&id)).and_then(|l| l.view.system()) {
                    webext::click(p.store, key, v, &self.win.ui, rect);
                }
            }
            Ui::ExtOptions { key } => webext::options(self.state.cur().store, &key),
            Ui::ExtAnswer { ticket, yes } => webext::answer(ticket, yes),
            Ui::Wallpaper { name } => {
                if name.len() < 20 && name.chars().all(|c| c.is_ascii_lowercase()) {
                    self.set_wallpaper(self.state.current, [name, String::new(), String::new()]);
                }
            }
            Ui::WallpaperShow { percent } => {
                self.state.cur_mut().settings.wallpaper_show = percent.clamp(10, 70);
                self.changed();
            }
            Ui::WallpaperFile { data } => self.make_wallpaper([String::new(), String::new()], move |dir, id| {
                wallpaper::add(dir, id, &wallpaper::decode(&data).unwrap_or_default())
            }),
            Ui::WallpaperGet { url, credit, source } => {
                let source = Some(source).filter(|s| s.starts_with("https://")).unwrap_or_default();
                self.make_wallpaper([credit.chars().take(200).collect(), source], move |dir, id| wallpaper::get(dir, id, &url));
            }
            Ui::WallpaperFind { q, page } => {
                let (proxy, id) = (self.proxy.clone(), self.state.current);
                thread::spawn(move || {
                    let found = wallpaper::find(&q, page);
                    let _ = proxy.send_event(Ev::Pictures(id, q, found));
                });
            }
            Ui::Overlay { on } => {
                if self.win.overlay != on && !self.win.docking {
                    (self.win.reveal, self.win.panel, self.win.slide) = (false, 0.0, None);
                }
                self.win.overlay = on;
                self.show();
                if on { drop(self.win.ui.focus()) } else { self.focus_page() }
            }
            Ui::Menu { rect } => {
                self.win.menu = rect;
                self.place_ui();
            }
            Ui::Open { input, new } => self.open(&input, new),
            Ui::Activate { id } => self.activate(id),
            Ui::Close { id } => self.close(id),
            Ui::Pin { id } => {
                if let Some(t) = self.state.tab_mut(id) {
                    t.pinned ^= true;
                    t.home = t.pinned.then(|| t.url.clone());
                    t.folder = None;
                }
                self.changed();
            }
            Ui::Move { id, before } => {
                let tabs = &mut self.state.cur_mut().tabs;
                if let Some(i) = tabs.iter().position(|t| t.id == id) {
                    let t = tabs.remove(i);
                    let to = before.and_then(|b| tabs.iter().position(|t| t.id == b)).unwrap_or(tabs.len());
                    tabs.insert(to, t);
                }
                self.changed();
            }
            Ui::Split { id } => {
                let p = self.state.cur_mut();
                p.split = id.filter(|i| p.active != Some(*i) && p.tab(*i).is_some());
                self.show();
            }
            Ui::Command { name } => self.command(&name),
            Ui::Suggest { q } => {
                let s = json!(self.state.cur().suggest(&q));
                let _ = self.win.ui.evaluate_script(&format!("suggestions({}, {s})", json!(q)));
            }
            Ui::Bookmark => {
                let p = self.state.cur_mut();
                if let Some(t) = p.active.and_then(|id| p.tab(id)).cloned() {
                    match p.bookmarks.iter().position(|b| b.url == t.url) {
                        Some(i) => drop(p.bookmarks.remove(i)),
                        None => p.bookmarks.push(Link { url: t.url, title: t.title }),
                    }
                }
                self.changed();
            }
            Ui::RemoveBookmark { url } => {
                self.state.cur_mut().bookmarks.retain(|b| b.url != url);
                self.changed();
            }
            Ui::ClearHistory => {
                self.state.cur_mut().history.clear();
                self.changed();
            }
            Ui::ProfileAdd { name, color } => {
                let id = self.state.add_profile(&name, &color);
                self.state.profile(id).into_iter().for_each(|p| self.want_extensions(p));
                self.changed();
                if self.picking { self.pick(id) } else { self.go_to_profile(id) }
            }
            Ui::ProfilePick { id } => self.pick(id),
            Ui::App { ask_profile, light, show_memory } => {
                (self.state.ask_profile, self.state.light, self.state.show_memory) = (ask_profile, light, show_memory);
                self.changed();
            }
            Ui::Memory => {
                let _ = self.win.ui.evaluate_script(&format!("memory({})", self.memory()));
            }
            Ui::ProfileSwitch { id } => {
                self.win.overlay = false;
                self.show();
                self.go_to_profile(id);
            }
            Ui::ProfileEdit { id, name, color } => {
                if let Some(p) = self.state.profile_mut(id) {
                    (p.name, p.color) = (name, color);
                }
                self.retitle();
                self.changed();
            }
            Ui::ProfileDelete { id } => self.delete_profile(id),
            Ui::ProfileControl { id, on } => {
                if let Some(p) = self.state.profile_mut(id) {
                    p.control = on;
                }
                self.sync_server();
                self.changed();
            }
            Ui::Settings { sleep_after_secs, search, block_ads, split_rows, top_tabs, servo } => {
                let s = &mut self.state.cur_mut().settings;
                let moved = s.top_tabs != top_tabs;
                s.servo = servo;
                (s.sleep_after_secs, s.search, s.block_ads, s.split_rows, s.top_tabs) =
                    (sleep_after_secs, search, block_ads, split_rows, top_tabs);
                if cfg!(windows) {
                    self.state.profiles.iter_mut().for_each(|p| p.settings.block_ads = block_ads);
                }
                self.apply_blocking();
                if !servo {
                    // Its pages come back in the system's engine.
                    let theirs = |app: &Self, id: &u64| app.live.get(id).is_some_and(|l| l.view.servo().is_some());
                    let tabs: Vec<u64> = self.state.cur().tabs.iter().map(|t| t.id).filter(|id| theirs(self, id)).collect();
                    for id in &tabs {
                        self.sleep(*id);
                    }
                    if !tabs.is_empty() {
                        self.show();
                        self.stop_engines();
                    }
                }
                if moved {
                    self.relayout();
                }
                self.changed();
            }
            Ui::RenameTab { id, name } => {
                if let Some(t) = self.state.tab_mut(id) {
                    t.name = Some(name.trim().to_string()).filter(|n| !n.is_empty());
                }
                self.changed();
            }
            Ui::PinHere { id } => {
                if let Some(t) = self.state.tab_mut(id) {
                    t.home = Some(t.url.clone());
                }
                self.changed();
            }
            Ui::ResetPin { id } => {
                if let Some(u) = self.state.tab_mut(id).and_then(|t| t.home.clone()) {
                    if self.live.contains_key(&id) {
                        self.go(id, &u);
                    } else if let Some(t) = self.state.tab_mut(id) {
                        t.url = u;
                        self.saved.remove(&id);
                    }
                }
                self.changed();
            }
            Ui::Duplicate { id } => {
                if let Some(u) = self.live_url(id)
                    && let Some(new) = self.state.add_tab(self.state.current, &u)
                {
                    self.activate(new);
                }
            }
            Ui::SleepNow { id } => {
                if !self.on_screen().contains(&id) {
                    self.sleep(id);
                }
            }
            Ui::Pause { id } => {
                if let Some(l) = self.live.get_mut(&id) {
                    l.playing = false;
                    l.view.run("document.querySelectorAll('video,audio').forEach(e => e.pause())");
                }
                self.asked.remove(&id);
                self.dirty();
            }
            Ui::TabFolder { id, folder } => {
                if let Some(t) = self.state.tab_mut(id) {
                    (t.folder, t.pinned) = (folder, false);
                }
                self.changed();
            }
            Ui::FolderAdd { name, tab } => {
                let id = self.state.new_id();
                let folders = &mut self.state.cur_mut().folders;
                let color = state::FOLDER_COLORS[folders.len() % state::FOLDER_COLORS.len()].into();
                folders.push(Folder { id, name, open: true, color });
                if let Some(t) = tab.and_then(|t| self.state.tab_mut(t)) {
                    (t.folder, t.pinned) = (Some(id), false);
                }
                self.changed();
            }
            Ui::FolderEdit { id, name, open, color } => {
                if let Some(f) = self.state.cur_mut().folders.iter_mut().find(|f| f.id == id) {
                    (f.name, f.open, f.color) = (name, open, state::clean_color(&color));
                }
                self.changed();
            }
            Ui::FolderDelete { id } => {
                let p = self.state.cur_mut();
                p.folders.retain(|f| f.id != id);
                p.tabs.iter_mut().filter(|t| t.folder == Some(id)).for_each(|t| t.folder = None);
                self.changed();
            }
            Ui::MoveProfile { id, profile } => {
                if self.state.profile(profile).is_none() {
                    return;
                }
                let Some(mut t) = self.state.tab_mut(id).cloned() else { return };
                self.close(id);
                self.state.cur_mut().closed.pop();
                t.folder = None;
                if let Some(p) = self.state.profile_mut(profile) {
                    p.tabs.push(t);
                }
                self.changed();
            }
            Ui::Route { host, profile } => {
                self.state.routes.retain(|r| r.host != host);
                if let Some(profile) = profile {
                    self.state.routes.push(Route { host, profile });
                }
                self.changed();
            }
            Ui::Boost { boost } => {
                let host = boost.host.clone();
                *self.state.cur_mut().boost_mut(&host) = boost;
                self.boost_now(&host);
            }
            Ui::BoostDelete { host } => {
                *self.state.cur_mut().boost_mut(&host) = boost::Boost { host: host.clone(), ..Default::default() };
                self.boost_now(&host);
                self.state.cur_mut().boosts.retain(|b| b.host != host);
            }
            Ui::ModSave { it, on } => {
                let made = mods::save(&self.data, &it);
                let (key, error) = match &made {
                    Ok(k) => (k.as_str(), None),
                    Err(e) => (it.key.as_str(), Some(e)),
                };
                let _ = self.win.ui.evaluate_script(&format!("modSaved({}, {})", json!(key), json!(error)));
                if made.is_ok() {
                    // Changing someone else's mod is not agreeing to run it.
                    if it.key.is_empty() || on {
                        self.trust_mod(key);
                    }
                    if on {
                        self.switch_mod(key, true);
                    }
                    self.read_mods();
                }
            }
            Ui::ModSwitch { key, on } => {
                if on {
                    self.trust_mod(&key);
                }
                self.switch_mod(&key, on);
                self.mods_changed();
            }
            Ui::ModRemove { key } => {
                self.state.profiles.iter_mut().for_each(|p| p.mods.retain(|k| *k != key));
                self.state.trusted_mods.retain(|k| *k != key);
                mods::remove(&self.data, &key);
                self.read_mods();
            }
            Ui::ModFile { data } => {
                let made = mods::import(&self.data, &wallpaper::decode(&data).unwrap_or_default());
                self.mod_trouble = made.err();
                self.read_mods();
            }
            Ui::ModShare { key } => {
                let made = mods::export(&self.data, &key, &self.download_dir());
                if let (Ok(p), false) = (&made, self.quiet) {
                    platform::show_in_folder(p);
                }
                self.mod_trouble = made.err();
                self.send_mods();
            }
            Ui::ModFolder => {
                let home = mods::home(&self.data);
                let guide = home.join("How mods work.md");
                let made = fs::create_dir_all(&home).and_then(|()| fs::write(&guide, mods::GUIDE));
                if made.is_ok() && !self.quiet {
                    platform::show_in_folder(&guide);
                }
            }
            Ui::ModsOff => self.mods_off(),
            Ui::ModsFine => {
                self.win.mods_since = None;
                let _ = fs::remove_file(self.mods_starting());
            }
            Ui::ModKeep { key, values } => mods::keep(&self.data, &key, &values),
            Ui::ModKeys { keys } => self.win.mod_keys = keys,
            Ui::ModPage { ticket, js } => {
                let js = format!("(()=>{{try{{return JSON.stringify({{ok:{js}??null}})}}catch(e){{return JSON.stringify({{error:String(e)}})}}}})()");
                let (profile, proxy) = (self.state.current, self.proxy.clone());
                match self.state.cur().active.and_then(|id| self.live.get(&id)) {
                    Some(l) => l.view.ask(&js, move |r| drop(proxy.send_event(Ev::ModAnswer(profile, ticket, r)))),
                    None => self.on_event(Ev::ModAnswer(profile, ticket, json!({ "error": "No page is open" }).to_string())),
                }
            }
            Ui::Glance { op } => {
                let id = self.win.glance;
                self.end_glance(op != "close");
                match (id, op.as_str()) {
                    (Some(id), "open") => self.activate(id),
                    (Some(id), "split") => self.on_ui(Ui::Split { id: Some(id) }),
                    _ => self.show(),
                }
            }
            Ui::Copy { text } => {
                let child = platform::copy_command().stdin(Stdio::piped()).spawn();
                if let Ok(mut c) = child {
                    let _ = c.stdin.take().map(|mut i| i.write_all(text.as_bytes()));
                    thread::spawn(move || c.wait());
                }
            }
            Ui::Library { q } => {
                let p = self.state.cur();
                let q = q.to_lowercase();
                let hit = |title: &str, url: &str| q.is_empty() || title.to_lowercase().contains(&q) || url.contains(&q);
                let seen: Vec<_> = p.history.iter().rev().filter(|v| hit(&v.title, &v.url)).take(150).collect();
                let closed: Vec<_> = p.closed.iter().rev().filter(|t| hit(&t.title, &t.url)).collect();
                let _ = self.win.ui.evaluate_script(&format!("library({})", json!({ "history": seen, "closed": closed })));
            }
            Ui::ReopenClosed { id } => {
                let p = self.state.cur_mut();
                if let Some(i) = p.closed.iter().position(|t| t.id == id) {
                    let t = p.closed.remove(i);
                    p.tabs.push(t);
                    self.activate(id);
                }
            }
            Ui::Download { url, quality, signed_in } => {
                let url = url.or_else(|| self.live_url(self.state.cur().active?));
                if let Some(u) = url {
                    let _ = self.start_download(u, quality, self.state.current, signed_in);
                }
            }
            Ui::DownloadCancel { id } => {
                if let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) {
                    d.status = "cancelled";
                    if let Some(pid) = d.pid.take() {
                        thread::spawn(move || downloads::kill(pid));
                    }
                }
                self.dirty();
            }
            Ui::DownloadClear => {
                let here = self.state.current;
                self.downloads.retain(|d| d.profile != here || !matches!(d.status, "done" | "failed" | "cancelled"));
                self.dirty();
            }
            Ui::DownloadShow { id } => {
                if let Some(p) = self.downloads.iter().find(|d| d.id == id).and_then(|d| d.path.as_ref()) {
                    platform::show_in_folder(p);
                }
            }
            Ui::ToolsInstall => {
                if self.tools_busy.is_some() {
                    return;
                }
                self.tools_busy = Some("Starting".into());
                self.tools_error = None;
                self.dirty();
                let (proxy, dir) = (self.proxy.clone(), self.data.join("tools"));
                thread::spawn(move || {
                    let r = downloads::install_tools(&dir, |s| drop(proxy.send_event(Ev::ToolStep(s.into()))));
                    let _ = proxy.send_event(Ev::ToolsReady(r));
                });
            }
            Ui::Find { q, back } => {
                if let Some(id) = self.state.cur().active {
                    self.in_system(id, After::Find(q, back));
                }
            }
        }
    }

    /// Applies a boost to this profile's open pages.
    fn boost_now(&mut self, host: &str) {
        let p = self.state.cur();
        for (t, l) in p.tabs.iter().filter_map(|t| Some((t, self.live.get(&t.id)?))) {
            if let Some(b) = p.boost(&t.url).filter(|b| b.host == host) {
                l.view.run(&b.script(true));
            }
        }
        self.changed();
    }

    // ---- mods ----------------------------------------------------------

    fn trust_mod(&mut self, key: &str) {
        if !self.state.trusted_mods.iter().any(|k| k == key) {
            self.state.trusted_mods.push(key.into());
        }
    }

    fn switch_mod(&mut self, key: &str, on: bool) {
        let list = &mut self.state.cur_mut().mods;
        list.retain(|k| k != key);
        if on {
            list.push(key.into());
        }
    }

    /// Reads the mods' files again.
    fn read_mods(&mut self) {
        self.mods = mods::all(&self.data);
        self.mods_changed();
    }

    /// The mods a profile has on, in the order they were turned on.
    fn mods_on(&self, profile: &state::Profile) -> Vec<&mods::Mod> {
        profile.mods.iter().filter_map(|k| self.mods.iter().find(|m| m.key == *k)).collect()
    }

    /// Tells every window and every awake page.
    fn mods_changed(&mut self) {
        self.note_features();
        for (id, l) in &self.live {
            if let Some((p, t)) = self.state.owner(*id).and_then(|p| Some((p, p.tab(*id)?)))
                && let Some(host) = state::host(&t.url)
            {
                l.view.run(&mods::page_styles(&self.mods_on(p), &host));
            }
        }
        self.each(Self::send_mods);
        self.changed();
    }

    fn note_features(&self) {
        let any = self.state.profiles.iter().any(|p| self.mods_on(p).iter().any(|m| m.adds_features()));
        FEATURES.store(any, Ordering::Relaxed);
    }

    fn send_mods(&mut self) {
        let p = self.state.cur();
        let kept: HashMap<&str, Value> =
            self.mods_on(p).iter().filter(|m| m.adds_features()).map(|m| (m.key.as_str(), mods::saved(&self.data, &m.key))).collect();
        let v = json!({
            "list": self.mods, "on": p.mods, "trusted": self.state.trusted_mods, "saved": kept,
            "examples": mods::examples(), "guide": mods::GUIDE, "trouble": self.mod_trouble,
        });
        let _ = self.win.ui.evaluate_script(&format!("mods({v})"));
    }

    /// Exists while a profile's mods are starting. Still there at the next
    /// start means they got the interface stuck.
    fn mods_starting(&self) -> PathBuf {
        mods::home(&self.data).join(format!(".starting-{}", self.state.current))
    }

    /// The interface is about to start the features of its mods.
    fn start_mods(&mut self) {
        let features: Vec<String> = self.mods_on(self.state.cur()).iter().filter(|m| m.adds_features()).map(|m| m.key.clone()).collect();
        let sign = self.mods_starting();
        if !features.is_empty() {
            if self.win.mods_since.is_none() && sign.exists() {
                let _ = fs::remove_file(&sign);
                self.state.cur_mut().mods.retain(|k| !features.contains(k));
                self.mod_trouble = Some(format!("Drift got stuck while opening, so these were turned off: {}.", features.join(", ")));
                self.note_features();
                self.changed();
            } else {
                let _ = fs::write(sign, "");
                self.win.mods_since = Some(Instant::now());
            }
        }
        self.send_mods();
    }

    /// Turns off every mod of this profile, also when one of them has the
    /// interface stuck.
    fn mods_off(&mut self) {
        self.state.cur_mut().mods.clear();
        let _ = fs::remove_file(self.mods_starting());
        self.win.mods_since = None;
        let features = FEATURES.load(Ordering::Relaxed);
        self.mods_changed();
        self.save();
        // One with features may have the interface stuck, so it is not asked.
        if features {
            platform::end_page(&self.win.ui);
            #[cfg(windows)]
            self.revive_ui();
        }
    }

    /// Loads the interface again after its process ended.
    fn revive_ui(&mut self) {
        (self.win.overlay, self.win.ui_ready, self.win.mods_since) = (false, false, None);
        let _ = self.win.ui.load_url(UI_URL);
    }

    /// Puts the mods for a site on a page that is loading or has loaded.
    fn mod_page(&self, id: u64, url: &str, finished: bool) {
        let Some((p, l)) = self.state.owner(id).filter(|p| !p.mods.is_empty()).zip(self.live.get(&id)) else { return };
        let Some(host) = state::host(url) else { return };
        let on = self.mods_on(p);
        l.view.run(&mods::page_styles(&on, &host));
        if finished {
            mods::page_scripts(&on, &host).iter().for_each(|js| l.view.run(js));
        }
    }

    fn apply_blocking(&self) {
        #[cfg(target_os = "macos")]
        self.state.profiles.iter().for_each(|p| self.want_extensions(p));
        for (id, l) in &self.live {
            if let Some(p) = self.state.owner(*id) {
                l.view.system().into_iter().for_each(|v| platform::set_blocking(v, p.settings.block_ads));
            }
        }
    }

    /// Pages can send anything here. Only messages carrying the token come from
    /// our script; without it the one thing accepted is a pick of an element
    /// to hide, and only while the person is picking.
    fn on_page(&mut self, id: u64, text: &str) {
        const KEYS: [&str; 24] = [
            "new-tab",
            "focus-url",
            "reopen",
            "close-tab",
            "find",
            "compact",
            "downloads",
            "settings",
            "next-tab",
            "prev-tab",
            "back",
            "forward",
            "zoom-in",
            "zoom-out",
            "zoom-reset",
            "fullscreen-on",
            "fullscreen-off",
            "library",
            "boost",
            "copy-url",
            "design",
            "zap",
            "mods",
            "mods-off",
        ];
        if !self.on_screen().contains(&id) {
            return;
        }
        let ours = text.strip_prefix(self.token.as_str());
        if ours.is_none()
            && let Some(what) = text.strip_prefix("tools:")
        {
            return self.on_design(id, what);
        }
        if ours.is_none() && !text.starts_with("zap:") {
            return;
        }
        let text = ours.unwrap_or(text);
        if cfg!(windows) && KEYS.contains(&text) {
            return self.command(text);
        }
        if text == "escape" {
            if self.win.glance.is_some() {
                self.end_glance(false);
                self.show();
                self.focus_page();
            }
            return;
        }
        if text == "moved" {
            let url = self.live_url(id);
            if let Some(t) = self.state.tab_mut(id)
                && let Some(url) = url.filter(|u| *u != t.url)
            {
                t.url = url;
                self.changed();
            }
            return;
        }
        let Some((kind, rest)) = text.split_once(':') else { return };
        if kind == "key" {
            if self.win.mod_keys.iter().any(|k| k == rest) {
                let _ = self.win.ui.evaluate_script(&format!("modKey({})", json!(rest)));
            }
            return;
        }
        if kind == "zap" {
            if rest == "!end" {
                self.win.zapping.take_if(|z| *z == id);
                return;
            }
            let url = self.live_url(id).unwrap_or_default();
            if self.win.zapping == Some(id)
                && rest.len() < 1500
                && !rest.contains(['{', '}', ';'])
                && let Some(h) = state::host(&url)
            {
                self.state.cur_mut().boost_mut(&h).hide.push(rest.into());
                self.boost_now(&h);
            }
            return;
        }
        if !rest.starts_with("http://") && !rest.starts_with("https://") {
            return;
        }
        match kind {
            "tab" => {
                let to = self.state.route(rest).unwrap_or(self.state.current);
                self.state.add_tab(to, rest); // stays asleep until looked at
                self.changed();
            }
            "split" if self.win.glance.is_none() => {
                if let Some(new) = self.state.add_tab(self.state.current, rest) {
                    self.on_ui(Ui::Split { id: Some(new) });
                }
            }
            "glance" if self.win.glance.is_none() => {
                self.win.glance = self.state.add_tab(self.state.current, rest);
                self.show();
                if let Some(l) = self.win.glance.and_then(|g| self.live.get(&g)) {
                    l.view.focus();
                }
            }
            _ => {}
        }
    }

    fn delete_profile(&mut self, id: u64) {
        if self.state.profiles.len() < 2 {
            return;
        }
        if self.state.profile(id).is_none() {
            return;
        }
        self.within(
            |w| w.profile == id,
            |app| {
                app.end_glance(false);
                let tabs: Vec<u64> = app.state.cur().tabs.iter().map(|t| t.id).collect();
                for t in tabs {
                    app.sleep(t);
                    app.saved.remove(&t);
                }
                if app.others.is_empty() {
                    // The only window stays and shows another profile.
                    let next = app.state.profiles.iter().find(|p| p.id != id).map_or(0, |p| p.id);
                    (app.win.profile, app.state.current) = (next, next);
                    app.show();
                } else {
                    app.close_window();
                }
            },
        );
        let Some(i) = self.state.profiles.iter().position(|p| p.id == id) else { return };
        let gone = self.state.profiles.remove(i);
        self.state.routes.retain(|r| r.profile != id);
        self.downloads.retain(|d| d.profile != id);
        self.state.current = self.win.profile;
        webext::forget(gone.store);
        self.offers.remove(&id);
        let _ = fs::remove_dir_all(extensions::home(&self.data, id));
        platform::erase_store(&self.data, gone.store);
        wallpaper::file(&self.data, &gone.settings.wallpaper).into_iter().for_each(|f| drop(fs::remove_file(f)));
        self.engines.remove(&id);
        servo::wait_for_all();
        let _ = fs::remove_dir_all(servo_data(&self.data, gone.store));
        self.sync_server();
        self.retitle();
        self.changed();
    }

    // ---- downloads -----------------------------------------------------

    /// Sites like YouTube change address without a page load, so ask the page.
    fn live_url(&self, id: u64) -> Option<String> {
        let saved = self.state.owner(id)?.tab(id)?.url.clone();
        Some(self.live.get(&id).and_then(|l| l.view.url()).filter(|u| u.starts_with("http")).unwrap_or(saved))
    }

    fn start_download(&mut self, url: String, quality: Quality, profile: u64, signed_in: bool) -> Result<u64, String> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err("Only web addresses can be downloaded".into());
        }
        if !self.tools.ready() {
            self.command("downloads");
            return Err("The download tools need a one-time setup in Drift's Downloads panel".into());
        }
        let dir = self.download_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let id = self.state.new_id();
        let cookies = signed_in.then(|| self.cookies(&url, profile, id)).flatten();
        self.downloads.insert(
            0,
            Download {
                id,
                title: url.clone(),
                url: url.clone(),
                quality: Some(quality),
                status: "starting",
                percent: None,
                speed: None,
                path: None,
                error: None,
                needs_login: false,
                pid: None,
                profile,
            },
        );
        self.dirty();
        let proxy = self.proxy.clone();
        downloads::start(url, quality, dir, self.tools.clone(), cookies, move |e| drop(proxy.send_event(Ev::Dl(id, e))));
        Ok(id)
    }

    /// Hands this one site's cookies to the downloader in a private file that
    /// is deleted when the download ends.
    fn cookies(&self, url: &str, profile: u64, id: u64) -> Option<PathBuf> {
        let p = self.state.profile(profile)?;
        let view = p.tabs.iter().find_map(|t| self.live.get(&t.id)?.view.system())?;
        let host = url::Url::parse(url).ok()?.host_str()?.to_string();
        let list: Vec<_> = view
            .cookies_for_url(url)
            .ok()?
            .iter()
            .map(|c| {
                let domain = c.domain().map_or(host.clone(), Into::into);
                let expires = c.expires_datetime().map_or(0, |t| t.unix_timestamp());
                (domain, c.path().unwrap_or("/").into(), c.secure().unwrap_or(false), expires, c.name().into(), c.value().into())
            })
            .collect();
        let file = self.data.join(format!("cookies-{id}.txt"));
        downloads::cookie_file(&file, &list).ok()?;
        Some(file)
    }

    fn on_download(&mut self, id: u64, e: DlEvent) {
        self.dirty();
        let Some(d) = self.downloads.iter_mut().find(|d| d.id == id) else { return };
        if d.status == "cancelled" {
            if let DlEvent::Pid(pid) = e {
                thread::spawn(move || downloads::kill(pid));
            }
            return;
        }
        match e {
            DlEvent::Pid(p) => d.pid = Some(p),
            DlEvent::Title(t) => d.title = t,
            DlEvent::Progress { percent, speed } => (d.status, d.percent, d.speed) = ("downloading", percent, speed),
            DlEvent::Finishing => d.status = "finishing",
            DlEvent::Done(p) => (d.status, d.path, d.pid) = ("done", p, None),
            DlEvent::Failed(m) => {
                d.needs_login = downloads::wants_login(&m);
                (d.status, d.error, d.pid) = ("failed", Some(m), None);
            }
        }
    }

    // ---- outside control -----------------------------------------------

    fn sync_server(&mut self) {
        if !self.state.profiles.iter().any(|p| p.control) {
            self.server = None;
        } else if self.server.is_none() {
            let proxy = self.proxy.clone();
            self.server = Server::start(&self.data, move |c, r| drop(proxy.send_event(Ev::Control(c, r))))
                .inspect_err(|e| eprintln!("control could not start: {e}"))
                .ok();
        }
    }

    fn on_control(&mut self, call: Call, reply: Reply) {
        if self.picking {
            return drop(reply.send(Err("Drift is waiting for someone to choose a profile in its window".into())));
        }
        // The tab says which profile is meant. Without one it is the profile
        // last used, if that may be controlled.
        let of_tab = call.args["tab"].as_u64().and_then(|t| self.state.owner(t));
        let may = [of_tab, Some(self.state.cur())].into_iter().flatten().chain(&self.state.profiles).find(|p| p.control);
        let Some(p) = may.map(|p| p.id) else {
            return drop(reply.send(Err("Control is off".into())));
        };
        if self.stuck.contains(&p) {
            return drop(reply.send(Err("This profile's window could not be opened".into())));
        }
        if !self.wins().any(|w| w.profile == p) {
            self.to_open.push((p, false));
            return drop(self.proxy.send_event(Ev::Control(call, reply)));
        }
        self.within(
            |w| w.profile == p,
            |app| {
                app.win.controlled = Some(Instant::now());
                app.dirty();
                if let Some(r) = app.control(call, &reply).transpose() {
                    let _ = reply.send(r);
                }
            },
        );
    }

    /// `Ok(None)` means the answer will be sent once the page responds.
    fn control(&mut self, call: Call, reply: &Reply) -> Result<Option<Value>, String> {
        let profile = self.state.cur();
        let pid = profile.id;
        let a = &call.args;
        let web = |v: &Value, engine: &str| {
            let u = v.as_str().and_then(|s| state::resolve(s, engine)).ok_or("A url is required")?;
            u.starts_with("http").then_some(u).ok_or("Only web addresses can be opened")
        };
        let engine = profile.settings.search.clone();
        let wait = |app: &mut Self, tab, then| {
            app.waiters.push(Waiter { tab, then, reply: reply.clone() });
            Ok(None)
        };
        match call.tool.as_str() {
            "list_tabs" => {
                let tabs = profile.tabs.iter().map(|t| {
                    json!({ "tab": t.id, "title": t.title, "url": t.url, "active": profile.active == Some(t.id), "awake": self.live.contains_key(&t.id) })
                });
                return Ok(Some(json!({ "profile": profile.name, "tabs": tabs.collect::<Vec<_>>() })));
            }
            "list_downloads" => {
                let list: Vec<_> = self.downloads.iter().filter(|d| d.profile == pid).collect();
                return Ok(Some(json!(list)));
            }
            "open_tab" => {
                let url = web(&a["url"], &engine)?;
                let id = self.state.add_tab(pid, &url).ok_or("No such profile")?;
                self.activate(id);
                return wait(self, id, None);
            }
            "download_video" => {
                let url = web(&a["url"], &engine)?;
                let q = serde_json::from_value(a["quality"].clone()).unwrap_or(Quality::P1080);
                return self.start_download(url, q, pid, false).map(|id| Some(json!({ "started": id })));
            }
            _ => {}
        }
        let id = match &a["tab"] {
            Value::Null => profile.active.ok_or("No tab is open. Use open_tab first.")?,
            v => v.as_u64().filter(|id| profile.tab(*id).is_some()).ok_or("No such tab in this profile")?,
        };
        if let Some(t) = self.state.tab_mut(id) {
            t.last_active = Some(Instant::now());
        }
        match call.tool.as_str() {
            "activate_tab" => {
                self.activate(id);
                return Ok(Some(json!("ok")));
            }
            "close_tab" => {
                self.close(id);
                return Ok(Some(json!("ok")));
            }
            "navigate" => {
                let url = web(&a["url"], &engine)?;
                self.go(id, &url);
                return wait(self, id, None);
            }
            _ => {}
        }
        if self.live.get(&id).is_none_or(|l| l.loading.is_some()) {
            self.wake(id);
            return wait(self, id, Some(call));
        }
        self.hold(id);
        let live = &self.live[&id];
        match call.tool.as_str() {
            "history" => {
                match a["action"].as_str() {
                    Some("back") => self.back(id),
                    Some("forward") => live.view.forward(),
                    Some("reload") => live.view.reload(),
                    _ => return Err("action must be back, forward or reload".into()),
                }
                Ok(Some(json!("ok")))
            }
            op @ ("snapshot" | "read_text" | "click" | "type" | "scroll") => {
                let reply = reply.clone();
                let js = format!("({AGENT_JS})({}, {a})", json!(op), AGENT_JS = AGENT_JS.trim());
                let done = move |r: String| drop(reply.send(page_answer(&r)));
                live.view.ask(&js, done);
                Ok(None)
            }
            _ => Err(format!("Unknown tool: {}", call.tool)),
        }
    }

    fn loaded(&mut self, id: u64) {
        if self.waiters.iter().any(|w| w.tab == id) {
            self.hold(id);
        }
        let (ready, rest): (Vec<_>, Vec<_>) = self.waiters.drain(..).partition(|w| w.tab == id);
        self.waiters = rest;
        for w in ready {
            match w.then {
                Some(call) => self.on_control(call, w.reply),
                None => {
                    let t = self.state.owner(id).and_then(|p| p.tab(id));
                    let _ = w.reply.send(Ok(json!({ "tab": id, "url": t.map(|t| &t.url), "title": t.map(|t| &t.title) })));
                }
            }
        }
    }

    // ---- events --------------------------------------------------------

    /// Handles an event in the window it belongs to.
    fn on_event(&mut self, e: Ev) {
        if let Ev::Ui(id, _) = e {
            return self.within(|w| w.window.id() == id, |app| app.handle(e));
        }
        let e = match e {
            Ev::Servo(p, start, v) => return self.within(|w| w.profile == p, |app| app.on_servo(p, start, &v)),
            Ev::Title(k, _) | Ev::Load(k, ..) | Ev::Page(k, _) if k & SPARE != 0 => return self.on_spare(e),
            e => e,
        };
        let tab = match &e {
            Ev::HandOver(id, ..) => *id,
            Ev::Title(id, _) | Ev::Load(id, ..) | Ev::OpenFrom(id, _) | Ev::Page(id, _) => *id,
            Ev::Busy(id, _) | Ev::Crashed(id) | Ev::FileStarted(id, ..) => *id,
            _ => return self.handle(e),
        };
        let Some(p) = self.state.owner(tab).map(|p| p.id) else { return };
        self.within(|w| w.profile == p, |app| app.handle(e));
    }

    fn handle(&mut self, e: Ev) {
        match e {
            #[cfg(all(debug_assertions, target_os = "macos"))]
            Ev::Command(c) if c.starts_with("test ") => self.test(&c[5..]),
            Ev::UiGone(id) => self.within(|w| w.window.id() == id, Self::revive_ui),
            Ev::Ui(_, text) => match serde_json::from_str(&text) {
                Ok(m) => self.on_ui(m),
                Err(e) => eprintln!("bad sidebar message: {e}"),
            },
            Ev::Command(name) => self.command(&name),
            Ev::Title(id, title) => {
                let url = self.live_url(id);
                if let Some(p) = self.state.owner_mut(id) {
                    if let Some(t) = p.tabs.iter_mut().find(|t| t.id == id) {
                        t.title = title.clone();
                        t.url = url.clone().unwrap_or(t.url.clone());
                    }
                    if let Some(v) = p.history.iter_mut().rev().find(|v| Some(&v.url) == url.as_ref()) {
                        v.title = title;
                    }
                }
                self.changed();
            }
            Ev::Load(id, finished, url) => {
                self.mod_page(id, &url, finished);
                let Some(l) = self.live.get_mut(&id) else { return };
                l.loading = (!finished).then(Instant::now);
                if !finished {
                    self.win.zapping.take_if(|z| *z == id); // the picker went with the page
                }
                if let Some(b) = self.state.owner(id).and_then(|p| p.boost(&url)) {
                    l.view.run(&b.script(finished));
                }
                if finished {
                    l.draw_design();
                    if l.restore > 0.0 {
                        l.view.run(&format!("scrollTo(0, {})", l.restore));
                        l.restore = 0.0;
                    }
                    if let Some(p) = self.state.owner_mut(id) {
                        let title = p.tab(id).map_or(String::new(), |t| t.title.clone());
                        p.record_visit(&url, &title);
                    }
                }
                if url.starts_with("http")
                    && let Some(t) = self.state.tab_mut(id)
                {
                    t.url = url;
                }
                if finished {
                    self.loaded(id);
                }
                self.changed();
            }
            Ev::Offer(profile, made) => {
                let v = match made {
                    Ok(o) => {
                        let had = self.state.profile(profile).and_then(|p| p.extensions.iter().find(|e| e.key == o.it.key));
                        let v = json!({ "offer": o, "had": had });
                        self.offers.insert(profile, o);
                        v
                    }
                    Err(e) => json!({ "error": e }),
                };
                self.tell_ui(profile, format!("extOffer({v})"));
            }
            Ev::ModAnswer(profile, ticket, raw) => {
                let (answer, error) = match page_answer(&raw) {
                    Ok(v) => (v, None),
                    Err(e) => (Value::Null, Some(e)),
                };
                self.tell_ui(profile, format!("modAnswer({ticket}, {answer}, {})", json!(error)));
            }
            Ev::Extension(store, what) => {
                if let Some(id) = self.state.profiles.iter().find(|p| p.store == store).map(|p| p.id) {
                    self.on_extension(id, store, what);
                }
            }
            Ev::OpenFrom(id, url) => {
                if !url.starts_with("http") {
                    return;
                }
                let Some((pid, split)) = self.state.owner(id).map(|p| (p.id, p.split)) else { return };
                if let Some(to) = self.state.route(&url).filter(|to| *to != pid) {
                    self.state.add_tab(to, &url);
                    return self.changed();
                }
                if let Some(new) = self.state.add_tab(pid, &url) {
                    self.activate(new);
                    if let Some(p) = self.state.profile_mut(pid) {
                        p.split = split;
                    }
                    self.show();
                }
            }
            Ev::Busy(id, r) => {
                let v = page_value(&r);
                let on_screen = self.on_screen().contains(&id);
                if let Some(l) = self.live.get_mut(&id) {
                    l.playing = v["media"] == json!(true);
                    self.dirty();
                }
                let used_since = self
                    .asked
                    .get(&id)
                    .is_none_or(|asked| self.state.owner(id).and_then(|p| p.tab(id)?.last_active).is_some_and(|t| t > *asked));
                if v["busy"] == json!(false) && !on_screen && !used_since {
                    if let Some(t) = self.state.tab_mut(id) {
                        t.scroll = v["y"].as_f64().unwrap_or(0.0);
                    }
                    self.sleep(id);
                    self.changed();
                }
            }
            Ev::Crashed(id) => {
                self.sleep(id);
                self.saved.remove(&id);
                if self.on_screen().contains(&id) {
                    self.show();
                }
            }
            Ev::Page(id, text) => self.on_page(id, &text),
            Ev::Wallpaper(profile, made) => {
                let error = made.as_ref().err().cloned();
                if let Ok(new) = made {
                    self.set_wallpaper(profile, new);
                }
                self.tell_ui(profile, format!("wallDone({})", json!(error)));
            }
            Ev::Pictures(profile, q, found) => {
                let v = match found {
                    Ok(list) => json!({ "q": q, "list": list, "error": null }),
                    Err(e) => json!({ "q": q, "list": [], "error": e }),
                };
                self.tell_ui(profile, format!("pictures({v})"));
            }
            Ev::Picked(id, hex) => {
                if let Some(l) = self.live.get(&id) {
                    l.view.run(&format!("window.__driftTools?.color({})", json!(hex)));
                }
                self.on_ui(Ui::Copy { text: hex });
            }
            Ev::BlockerReady => {
                self.apply_blocking();
            }
            Ev::FileStarted(tab, url, path) => {
                let profile = self.state.owner(tab).map_or(self.state.current, |p| p.id);
                let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let id = self.state.new_id();
                self.downloads.insert(
                    0,
                    Download {
                        id,
                        url,
                        title,
                        quality: None,
                        status: "downloading",
                        percent: None,
                        speed: None,
                        path: Some(path),
                        error: None,
                        needs_login: false,
                        pid: None,
                        profile,
                    },
                );
                self.dirty();
            }
            Ev::FileDone(url, path, ok) => {
                let d = self.downloads.iter_mut().find(|d| d.status == "downloading" && d.quality.is_none() && d.url == url);
                if let Some(d) = d {
                    d.status = if ok { "done" } else { "failed" };
                    d.path = path.or(d.path.take());
                }
                self.dirty();
            }
            Ev::Dl(id, e) => self.on_download(id, e),
            Ev::ToolStep(s) => {
                self.tools_busy = Some(s);
                self.dirty();
            }
            Ev::ToolsReady(r) => {
                self.tools_busy = None;
                match r {
                    Ok(t) => self.tools = t,
                    Err(e) => self.tools_error = Some(e),
                }
                self.dirty();
            }
            Ev::Control(call, reply) => self.on_control(call, reply),
            Ev::HandOver(id, url, cookies, y) => {
                let Some(l) = self.live.get_mut(&id) else { return };
                let Some(s) = l.spare.as_ref().filter(|_| l.swap.is_some()) else { return };
                let host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
                for mut c in cookies.into_iter().filter_map(|c| wry::cookie::Cookie::parse(c).ok()) {
                    if c.domain().is_none() {
                        c.set_domain(host.clone());
                    }
                    if c.path().is_none() {
                        c.set_path("/");
                    }
                    let _ = s.view.set_cookie(&c);
                }
                let _ = s.view.load_url(&url);
                l.restore = y;
            }
            Ev::Servo(..) => {}
        }
    }

    fn next_wake(&self) -> ControlFlow {
        let now = Instant::now();
        if platform::GLIDES
            && let Some(left) = self.wins().filter_map(|w| w.slide.as_ref()).map(|s| s.left(now)).min()
        {
            return ControlFlow::WaitUntil(now + left);
        }
        if self.wins().any(|w| w.slide.is_some() || w.settle > 0) {
            return ControlFlow::WaitUntil(now + FRAME);
        }
        let swapping = self.live.values().any(|l| l.spare.is_some());
        let idle = swapping || self.live.len() > self.live.values().filter(|l| l.shown).count();
        let loading = self.live.values().any(|l| l.loading.is_some());
        let leaving = !self.live.is_empty() && self.wins().any(|w| !w.focused && !w.away);
        let tick =
            (idle || loading || leaving || self.wins().any(|w| w.controlled.is_some())).then(|| now + if idle { FAST_TICK } else { TICK });
        match (self.save_at, tick) {
            (Some(a), Some(b)) => ControlFlow::WaitUntil(a.min(b)),
            (Some(a), None) | (None, Some(a)) => ControlFlow::WaitUntil(a),
            _ => ControlFlow::Wait,
        }
    }

    fn tick(&mut self) {
        if self.wins().any(|w| w.slide.is_some()) {
            return self.each(Self::step_slide);
        }
        self.each(Self::tick_window);
        if self.save_at.is_some_and(|t| t <= Instant::now()) {
            self.save();
        }
        self.check_spares();
        self.check_sleepers();
    }

    fn tick_window(&mut self) {
        if self.win.settle > 0 {
            self.win.settle -= 1;
            self.place_ui();
        }
        if self.win.controlled.is_some_and(|t| t.elapsed() > TICK) {
            self.win.controlled = None;
            self.win.ui_dirty = true;
        }
        // Also when it comes back without being clicked.
        let away = self.win.window.is_minimized();
        if self.win.away != away {
            self.win.away = away;
            self.trace(0, if away { "window minimized" } else { "window back" });
            self.show();
        }
    }

    fn on_window(&mut self, id: WindowId, e: &WindowEvent) {
        match e {
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.within(|w| w.window.id() == id, |app| app.show()),
            WindowEvent::Focused(true) => {
                if self.enter(|w| w.window.id() == id) {
                    self.on_focus(true);
                }
            }
            WindowEvent::Focused(false) => self.within(|w| w.window.id() == id, |app| app.on_focus(false)),
            WindowEvent::CloseRequested => self.within(|w| w.window.id() == id, Self::close_window),
            _ => {}
        }
    }

    fn on_focus(&mut self, focused: bool) {
        self.win.focused = focused;
        self.win.settle = SETTLE;
        if focused {
            // Someone may be back from their own editor.
            let now = mods::all(&self.data);
            if now != self.mods {
                self.mods = now;
                self.mods_changed();
            }
        }
        if focused && self.win.away {
            self.win.away = false;
            self.show();
        }
    }
}

/// The sidebar moving from one place to another.
struct Slide {
    start: Instant,
    from: f64,
    to: f64,
}

impl Slide {
    fn left(&self, now: Instant) -> Duration {
        SLIDE.mul_f64((self.to - self.from).abs()).saturating_sub(now.duration_since(self.start))
    }

    /// Where it is now, and whether it has arrived. Starts fast and settles
    /// gently; turning back halfway takes proportionally less time.
    fn at(&self, now: Instant) -> (f64, bool) {
        let whole = SLIDE.as_secs_f64() * (self.to - self.from).abs();
        let t = if whole > 0.0 { now.duration_since(self.start).as_secs_f64() / whole } else { 1.0 };
        if t >= 1.0 {
            return (self.to, true);
        }
        (self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3)), false)
    }
}

/// Where a profile's Servo keeps its logins and site data.
fn servo_data(data: &Path, store: [u8; 16]) -> PathBuf {
    let name: String = store.iter().map(|b| format!("{b:02x}")).collect();
    data.join("servo").join(name)
}

fn find_script(q: &str, back: bool) -> String {
    format!("window.find({}, false, {back}, true)", json!(q))
}

/// Links that sign someone in or confirm something often work only once, and
/// they carry a code. Those, and pages on this computer, load in one engine.
fn safe_to_load_twice(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    let named = u.domain().is_some_and(|d| d.contains('.'));
    let code = |s: &str| s.len() >= 20 && s.chars().any(|c| c.is_ascii_digit()) && !s.contains(['-', '_', '.']);
    let act = ["confirm", "verify", "unsubscribe", "logout", "signout", "delete", "invite", "reset", "token", "auth"];
    let path = u.path().to_lowercase();
    named && u.query().is_none() && !path.split('/').any(code) && !act.iter().any(|a| path.contains(a))
}

fn blocked_hosts() -> impl Iterator<Item = &'static str> {
    BLOCKLIST.lines().filter(|l| !l.is_empty())
}

/// Script results arrive as JSON, and ours are JSON text inside that.
fn page_value(raw: &str) -> Value {
    match serde_json::from_str(raw) {
        Ok(Value::String(s)) => serde_json::from_str(&s).unwrap_or(Value::Null),
        Ok(v) => v,
        Err(_) => Value::Null,
    }
}

fn page_answer(raw: &str) -> Outcome {
    let mut v = page_value(raw);
    match (v["error"].as_str(), v.get("ok").is_some()) {
        (Some(e), _) => Err(e.into()),
        (None, true) => Ok(v["ok"].take()),
        _ => Err("The page did not answer".into()),
    }
}

fn data_dir() -> PathBuf {
    let args: Vec<_> = env::args_os().collect();
    let given = args.iter().position(|a| a == "--data-dir").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    given.unwrap_or_else(|| {
        directories::ProjectDirs::from("", "", "Drift").map_or_else(|| "drift-data".into(), |d| d.data_local_dir().into())
    })
}

fn build_ui(
    window: &Window,
    data: PathBuf,
    ctx: &mut WebContext,
    block: bool,
    proxy: EventLoopProxy<Ev>,
    other: Option<&WebView>,
) -> wry::Result<WebView> {
    let id = window.id();
    let gone = proxy.clone();
    platform::ui_options(WebViewBuilder::new_with_web_context(ctx), block, other, move || drop(gone.send_event(Ev::UiGone(id))))
        .with_custom_protocol("drift".into(), move |_, ask| {
            if let Some(name) = ask.uri().path().strip_prefix("/ext/") {
                let (picture, kind) = extensions::icon(&data, name).unwrap_or_default();
                return Response::builder()
                    .status(if picture.is_empty() { 404 } else { 200 })
                    .header("Content-Type", kind)
                    .header("Cache-Control", "no-store")
                    // A picture may be opened by itself, and must not run.
                    .header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'")
                    .body(picture.into())
                    .unwrap();
            }
            if let Some(name) = ask.uri().path().strip_prefix("/mod/") {
                let found = mods::file(&data, name);
                return Response::builder()
                    .status(if found.is_some() { 200 } else { 404 })
                    .header("Content-Type", found.as_ref().map_or("text/plain", |f| f.1))
                    .header("Cache-Control", "no-store")
                    .header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'")
                    .body(found.map(|f| f.0).unwrap_or_default().into())
                    .unwrap();
            }
            if let Some(name) = ask.uri().path().strip_prefix("/wall/") {
                let picture = wallpaper::file(&data, name).and_then(|f| fs::read(f).ok());
                return Response::builder()
                    .status(if picture.is_some() { 200 } else { 404 })
                    .header("Content-Type", "image/jpeg")
                    .header("Cache-Control", "no-store")
                    .body(picture.unwrap_or_default().into())
                    .unwrap();
            }
            Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .header("Content-Security-Policy", if FEATURES.load(Ordering::Relaxed) { format!("{UI_CSP}; connect-src https:") } else { UI_CSP.into() })
                .body(UI_HTML.as_bytes().into())
                .unwrap()
        })
        .with_url(UI_URL)
        .with_accept_first_mouse(true)
        .with_navigation_handler(|u| u.starts_with(UI_URL))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |r| drop(proxy.send_event(Ev::Ui(id, r.into_body()))))
        .with_bounds(Rect { position: LogicalPosition::new(0, 0).into(), size: window.inner_size().into() })
        .build_as_child(window)
}

/// Opens a window for a profile; `back` leaves the other windows in front.
#[allow(clippy::too_many_arguments)]
fn new_window(
    target: &EventLoopWindowTarget<Ev>,
    ctx: &mut WebContext,
    data: &Path,
    proxy: &EventLoopProxy<Ev>,
    profile: &state::Profile,
    block: bool,
    back: bool,
    near: Option<&Win>,
) -> Result<Win, String> {
    let mut builder = WindowBuilder::new()
        .with_title("Drift")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(560.0, 400.0))
        .with_visible(!back)
        .with_focused(!back);
    if let Some(w) = near
        && let Ok(at) = w.window.outer_position()
    {
        let at = at.to_logical::<f64>(w.window.scale_factor());
        builder = builder.with_position(LogicalPosition::new(at.x + 28.0, at.y + 28.0));
    }
    let window = platform::window_options(builder).build(target).map_err(|e| e.to_string())?;
    let ui = build_ui(&window, data.to_path_buf(), ctx, block, proxy.clone(), near.map(|w| &w.ui)).map_err(|e| e.to_string())?;
    if back {
        platform::show_behind(&window);
        platform::keep_drawing(&ui);
    }
    Ok(Win {
        profile: profile.id,
        ui,
        window,
        overlay: false,
        reveal: false,
        panel: 0.0,
        slide: None,
        settle: SETTLE,
        docking: false,
        layer: None,
        menu: None,
        page_fullscreen: false,
        glance: None,
        zapping: None,
        mod_keys: vec![],
        mods_since: None,
        away: false,
        focused: !back,
        controlled: None,
        ui_ready: false,
        ui_dirty: false,
        sent: HashMap::new(),
    })
}

fn clean_leftovers(data: &Path) {
    for f in fs::read_dir(data).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.starts_with("cookies-") || name == "control.json" {
            let _ = fs::remove_file(f.path());
        }
    }
}

/// Prints when things happen, for tests.
#[cfg(debug_assertions)]
fn mark(what: &str) {
    if env::var_os("DRIFT_TIMES").is_some() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        println!("time {now} {what}");
    }
}
#[cfg(not(debug_assertions))]
fn mark(_: &str) {}

fn main() {
    mark("main");
    let data = data_dir();
    if env::args().any(|a| a == "--mcp") {
        return control::run_mcp(&data);
    }
    fs::create_dir_all(&data).expect("could not create the data folder");
    let state = State::load(&data.join("state.json"));
    #[cfg(target_os = "macos")]
    platform::start_lean(state.light);
    clean_leftovers(&data);

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let quiet = env::args().any(|a| a == "--background");
    #[cfg(target_os = "macos")]
    if quiet {
        platform::stay_back(&mut event_loop);
    }
    let proxy = event_loop.create_proxy();
    let mut ctx = WebContext::new(Some(data.join("web")));
    let block = state.cur().settings.block_ads;
    let win = new_window(&event_loop, &mut ctx, &data, &proxy, state.cur(), block, quiet, None).unwrap_or_else(|e| {
        eprintln!("The browser window did not open: {e}. On Windows, install the Microsoft Edge WebView2 Runtime.");
        std::process::exit(1)
    });
    mark("window made");
    let menu_proxy = proxy.clone();
    let menu = platform::menu(move |c| drop(menu_proxy.send_event(Ev::Command(c))));
    let picking = state.ask_profile && state.profiles.len() > 1;
    let to_open = state.open.iter().filter(|p| **p != win.profile && !picking).map(|p| (*p, false)).collect();
    let mut app = App {
        live: HashMap::new(),
        win,
        others: vec![],
        to_open,
        stuck: vec![],
        ctx,
        server: None,
        state,
        proxy,
        tools: downloads::find_tools(&data.join("tools")),
        quiet,
        block,
        downloads: vec![],
        tools_busy: None,
        tools_error: None,
        waiters: vec![],
        asked: HashMap::new(),
        engines: HashMap::new(),
        starts: 0,
        trail: HashMap::new(),
        saved: HashMap::new(),
        offers: HashMap::new(),
        picking,
        token: state::random_bytes::<16>().iter().map(|b| format!("{b:02x}")).collect(),
        save_at: None,
        mods: mods::all(&data),
        mod_trouble: None,
        data,
    };
    app.note_features();
    app.retitle();
    app.sync_server();
    let blocker = app.proxy.clone();
    let asked = app.proxy.clone();
    webext::prepare(quiet, move |store, what| drop(asked.send_event(Ev::Extension(store, what))));
    app.state.profiles.iter().for_each(|p| app.want_extensions(p));
    platform::prepare_blocker(move || drop(blocker.send_event(Ev::BlockerReady)));

    #[cfg(all(debug_assertions, target_os = "macos"))]
    if quiet {
        app.wins().for_each(|w| platform::ghost(&w.window));
        let input = app.proxy.clone();
        thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                let _ = input.send_event(Ev::Command(format!("test {line}")));
            }
        });
    }

    #[cfg(debug_assertions)]
    if env::var_os("DRIFT_TIMES").is_some() {
        let beat = app.proxy.clone();
        thread::spawn(move || {
            loop {
                let _ = beat.send_event(Ev::Command(format!("test beat {}", state::now_ms())));
                thread::sleep(Duration::from_millis(10));
            }
        });
    }
    event_loop.run(move |event, target, flow| {
        let _ = &menu;
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => app.tick(),
            Event::UserEvent(Ev::Command(c)) if c == "quit" => {
                app.save();
                *flow = ControlFlow::Exit;
                return;
            }
            Event::UserEvent(e) => app.on_event(e),
            Event::WindowEvent { window_id, event, .. } => app.on_window(window_id, &event),
            Event::LoopDestroyed => {
                app.save();
                // Quitting right after opening is not getting stuck.
                app.each(|app| {
                    if app.win.mods_since.is_some_and(|t| t.elapsed() < TICK) {
                        let _ = fs::remove_file(app.mods_starting());
                    }
                });
                app.server = None;
                app.live.clear();
                app.engines.clear();
                servo::wait_for_all();
                for d in app.downloads.iter().filter_map(|d| d.pid) {
                    downloads::kill(d);
                }
                return;
            }
            Event::MainEventsCleared if app.wins().any(|w| w.ui_dirty) => app.each(|app| {
                if app.win.ui_dirty {
                    app.render();
                }
            }),
            _ => {}
        }
        app.open_pending(target);
        *flow = app.next_wake();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_time_links_load_once() {
        for ok in ["https://bbc.com/", "https://en.wikipedia.org/wiki/Web_browser", "https://a.com/blog/2026-12-30-a-long-title-here"] {
            assert!(safe_to_load_twice(ok), "{ok}");
        }
        for no in [
            "https://a.com/login?code=1",
            "https://a.com/magic/8f3a9c0b1d2e4f5a6b7c8d9e",
            "https://a.com/verify/x",
            "http://localhost:3000/",
            "http://127.0.0.1/",
            "file:///a",
        ] {
            assert!(!safe_to_load_twice(no), "{no}");
        }
    }

    #[test]
    fn sidebar_slides_smoothly_and_can_turn_back() {
        let start = Instant::now();
        let s = Slide { start, from: 0.0, to: 1.0 };
        let mut last = 0.0;
        for ms in (0..220).step_by(8) {
            let (at, done) = s.at(start + Duration::from_millis(ms));
            assert!(at >= last && at < 1.0 && !done);
            last = at;
        }
        assert_eq!(s.at(start + SLIDE), (1.0, true));
        let back = Slide { start, from: 0.5, to: 0.0 };
        assert_eq!(back.at(start), (0.5, false));
        assert_eq!(back.at(start + SLIDE / 2), (0.0, true));
        assert_eq!(Slide { start, from: 1.0, to: 1.0 }.at(start), (1.0, true));
    }
}

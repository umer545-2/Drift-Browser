//! Pages shown by Servo, which runs as a program of its own (see servo/), one
//! for each profile. Where it has not been built, every page uses the system's
//! engine and nothing here is ever made.

use serde_json::Value;

/// The Servo release Drift is built with. Sites that failed are tried again
/// when it changes.
pub const VERSION: &str = "0.9.0";

/// Sites that need what this Servo release does not have. Shorten this list
/// with every update.
pub const AWAY: &[&str] = &[
    // Sound and video.
    "youtube.com",
    "youtu.be",
    "instagram.com",
    "tiktok.com",
    "facebook.com",
    "x.com",
    "twitter.com",
    "vimeo.com",
    "dailymotion.com",
    "twitch.tv",
    "netflix.com",
    "primevideo.com",
    "disneyplus.com",
    "hulu.com",
    "spotify.com",
    "soundcloud.com",
    "music.apple.com",
    "tv.apple.com",
    // Calls and heavy web apps.
    "meet.google.com",
    "zoom.us",
    "teams.microsoft.com",
    "web.whatsapp.com",
    "docs.google.com",
    "drive.google.com",
];

pub use os::{Link, View, start, wait_for_all};

#[cfg(not(target_os = "macos"))]
mod os {
    use super::*;
    use std::{path::Path, rc::Rc};

    pub enum Link {}
    pub enum View {}

    pub fn start(_: &Path, _: impl Fn(Value) + Send + 'static) -> Option<Rc<Link>> {
        None
    }
    pub fn wait_for_all() {}

    impl Link {
        pub fn pid(&self) -> u32 {
            match *self {}
        }
        pub fn set_away(&self, _: &[String]) {
            match *self {}
        }
        pub fn on_result(&self, _: &Value) {
            match *self {}
        }
        pub fn cookies(&self, _: &str, _: impl FnOnce(Vec<String>) + 'static) {
            match *self {}
        }
    }

    impl View {
        #[allow(clippy::too_many_arguments)]
        pub fn new(_: &Rc<Link>, _: u64, _: &tao::window::Window, _: &str, _: bool, _: &str, _: &[&str]) -> Option<Self> {
            None
        }
        pub fn link(&self) -> &Rc<Link> {
            match *self {}
        }
        pub fn send(&self, _: &str, _: Value) {
            match *self {}
        }
        pub fn eval(&self, _: &str, _: impl FnOnce(String) + 'static) {
            match *self {}
        }
        pub fn on(&self, _: &Value, _: bool) {
            match *self {}
        }
        pub fn url(&self) -> String {
            match *self {}
        }
        pub fn set_bounds(&self, _: f64, _: f64, _: f64, _: f64) {
            match *self {}
        }
        pub fn look(&self, _: f64, _: bool) {
            match *self {}
        }
        pub fn show(&self, _: bool) {
            match *self {}
        }
        pub fn focus(&self) {
            match *self {}
        }
        pub fn focused(&self) -> bool {
            match *self {}
        }
        pub fn cover(&self, _: &wry::WebView) {
            match *self {}
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;
    use objc2::{
        DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, ProtocolObject, Sel},
        sel,
    };
    use objc2_app_kit::{NSEvent, NSEventModifierFlags as Mods, NSResponder, NSTextInputClient, NSView};
    use objc2_foundation::{
        NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSPoint, NSRange, NSRangePointer, NSRect, NSSize, NSString,
    };
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        env,
        io::{BufRead, BufReader, Write},
        path::{Path, PathBuf},
        process::{Child, ChildStdin, Command, Stdio},
        rc::Rc,
        sync::Mutex,
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };
    use tao::{platform::macos::WindowExtMacOS, window::Window};
    use wry::WebViewExtMacOS;

    /// Engines on their way out, which are still saving their logins.
    static LEAVING: Mutex<Vec<(PathBuf, JoinHandle<()>)>> = Mutex::new(Vec::new());

    type Waiting = HashMap<u64, Box<dyn FnOnce(Value)>>;

    /// A running engine. It is closed when the last page and the app let go.
    pub struct Link {
        child: Cell<Option<Child>>,
        out: RefCell<Option<ChildStdin>>,
        pid: u32,
        data: PathBuf,
        seq: Cell<u64>,
        waiting: RefCell<Waiting>,
    }

    fn program() -> Option<PathBuf> {
        let here = env::current_exe().ok()?;
        Some(here.with_file_name("drift-servo")).filter(|p| p.is_file())
    }

    /// Starts an engine that keeps its data in `data`.
    pub fn start(data: &Path, event: impl Fn(Value) + Send + 'static) -> Option<Rc<Link>> {
        let program = program()?;
        // The last one for this profile must have saved before this one reads.
        let _ = std::fs::remove_dir_all(data.join("uploads"));
        let before: Vec<_> = LEAVING.lock().ok()?.extract_if(.., |(d, _)| d == data).collect();
        before.into_iter().for_each(|(_, t)| drop(t.join()));
        let mut child = Command::new(program).arg(data).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (out, lines) = (child.stdin.take()?, child.stdout.take()?);
        thread::spawn(move || {
            for line in BufReader::new(lines).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str(&line) {
                    event(v);
                }
            }
            event(json!({ "on": "gone" }));
        });
        Some(Rc::new(Link {
            pid: child.id(),
            child: Cell::new(Some(child)),
            out: RefCell::new(Some(out)),
            data: data.into(),
            seq: Cell::new(0),
            waiting: RefCell::default(),
        }))
    }

    /// Lets engines that are closing finish saving.
    pub fn wait_for_all() {
        let all: Vec<_> = LEAVING.lock().map(|mut l| l.drain(..).collect()).unwrap_or_default();
        all.into_iter().for_each(|(_, t)| drop(t.join()));
    }

    impl Drop for Link {
        fn drop(&mut self) {
            self.out.take(); // tells it to finish
            let Some(mut child) = self.child.take() else { return };
            let t = thread::spawn(move || {
                let started = Instant::now();
                while matches!(child.try_wait(), Ok(None)) {
                    if started.elapsed() > Duration::from_secs(5) {
                        let _ = child.kill();
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
            if let Ok(mut l) = LEAVING.lock() {
                l.retain(|(_, t)| !t.is_finished());
                l.push((self.data.clone(), t));
            }
        }
    }

    impl Link {
        pub fn pid(&self) -> u32 {
            self.pid
        }

        fn send(&self, what: &str, mut v: Value) {
            v["do"] = what.into();
            if let Some(out) = self.out.borrow_mut().as_mut() {
                let _ = writeln!(out, "{v}");
            }
        }

        fn ask(&self, what: &str, mut v: Value, done: impl FnOnce(Value) + 'static) {
            let seq = self.seq.get() + 1;
            self.seq.set(seq);
            v["seq"] = seq.into();
            self.waiting.borrow_mut().insert(seq, Box::new(done));
            self.send(what, v);
        }

        pub fn set_away(&self, hosts: &[String]) {
            self.send("away", json!({ "hosts": hosts }));
        }

        pub fn on_result(&self, v: &Value) {
            let done = v["seq"].as_u64().and_then(|s| self.waiting.borrow_mut().remove(&s));
            if let Some(done) = done {
                done(v["value"].clone());
            }
        }

        /// The site's cookies, each as it would be written in a header.
        pub fn cookies(&self, url: &str, done: impl FnOnce(Vec<String>) + 'static) {
            self.ask("cookies", json!({ "url": url }), |v| {
                done(v.as_array().into_iter().flatten().filter_map(|c| c.as_str().map(Into::into)).collect());
            });
        }
    }

    pub struct View {
        id: u64,
        link: Rc<Link>,
        ns: Retained<PageView>,
        url: RefCell<String>,
    }

    impl Drop for View {
        fn drop(&mut self) {
            self.send("close", json!({}));
            self.ns.removeFromSuperview();
        }
    }

    impl View {
        /// `block` lists hosts to refuse, and `script` runs before each page.
        pub fn new(link: &Rc<Link>, id: u64, window: &Window, url: &str, dark: bool, script: &str, block: &[&str]) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            // SAFETY: the window outlives the call and is used on its own thread.
            let parent: &NSView = unsafe { window.ns_view().cast::<NSView>().as_ref()? };
            let frame = parent.bounds();
            let scale = window.scale_factor();
            let ns = PageView::alloc(mtm).set_ivars(Ivars { id, link: link.clone(), scale: Cell::new(scale), ..Default::default() });
            // SAFETY: the plain NSView initializer.
            let ns: Retained<PageView> = unsafe { msg_send![super(ns), initWithFrame: frame] };
            ns.setHidden(true);
            ns.setWantsLayer(true);
            parent.addSubview(&ns);
            let v = View { id, link: link.clone(), ns, url: RefCell::new(url.into()) };
            let (w, h) = v.ns.pixels();
            v.send("open", json!({ "url": url, "w": w, "h": h, "scale": scale, "dark": dark, "script": script, "block": block }));
            Some(v)
        }

        pub fn link(&self) -> &Rc<Link> {
            &self.link
        }

        pub fn send(&self, what: &str, mut v: Value) {
            v["id"] = self.id.into();
            self.link.send(what, v);
        }

        /// The answer is JSON text, the same as the system's engine gives.
        pub fn eval(&self, js: &str, done: impl FnOnce(String) + 'static) {
            self.link.ask("eval", json!({ "id": self.id, "js": js }), |v| done(v.to_string()));
        }

        /// Handles what only concerns the view. `quiet` answers questions with
        /// no instead of showing them.
        pub fn on(&self, e: &Value, quiet: bool) {
            match e["on"].as_str().unwrap_or("") {
                "view" => self.ns.host(e["layer"].as_u64().unwrap_or(0) as u32),
                "url" => *self.url.borrow_mut() = e["url"].as_str().unwrap_or("").into(),
                "cursor" => self.ns.set_cursor(e["cursor"].as_str().unwrap_or("")),
                "ask" => {
                    let choice = if quiet { Value::Null } else { self.ns.ask(e["kind"].as_str().unwrap_or(""), &e["with"]) };
                    self.link.send("pick", json!({ "ask": e["ask"], "choice": choice }));
                }
                _ => {}
            }
        }

        pub fn url(&self) -> String {
            self.url.borrow().clone()
        }

        pub fn set_bounds(&self, x: f64, y: f64, w: f64, h: f64) {
            // SAFETY: reads the size of the view this one is in.
            let Some(parent) = (unsafe { self.ns.superview() }) else { return };
            let top = if parent.isFlipped() { y } else { parent.bounds().size.height - y - h };
            let frame = NSRect::new(NSPoint::new(x, top), NSSize::new(w, h));
            if self.ns.frame() != frame {
                self.ns.setFrame(frame);
            }
        }

        /// Rounded corners, and fading behind a preview.
        pub fn look(&self, radius: f64, dim: bool) {
            // SAFETY: standard layer calls on the main thread.
            unsafe {
                let layer: *mut AnyObject = msg_send![&self.ns, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: radius];
                    let _: () = msg_send![layer, setMasksToBounds: true];
                }
            }
            self.ns.setAlphaValue(if dim { 0.3 } else { 1.0 });
        }

        pub fn show(&self, on: bool) {
            self.ns.setHidden(!on);
            self.send("show", json!({ "on": on }));
        }

        pub fn focus(&self) {
            if let Some(w) = self.ns.window() {
                w.makeFirstResponder(Some(&self.ns));
            }
        }

        pub fn focused(&self) -> bool {
            let mine: &NSResponder = &self.ns;
            self.ns.window().and_then(|w| w.firstResponder()).is_some_and(|r| std::ptr::eq(&raw const *r, mine))
        }

        /// Puts another page right under this one, where it can get ready.
        pub fn cover(&self, other: &wry::WebView) {
            let other = other.webview();
            let other: &AnyObject = &other;
            // SAFETY: both views are in the same window, on the main thread.
            unsafe {
                let parent: *mut AnyObject = msg_send![&self.ns, superview];
                if !parent.is_null() {
                    let _: () = msg_send![parent, addSubview: other, positioned: -1isize, relativeTo: &*self.ns];
                }
            }
        }
    }

    pub struct Ivars {
        id: u64,
        link: Rc<Link>,
        scale: Cell<f64>,
        cursor: Cell<Option<&'static str>>,
        /// Text being put together, for accents and languages that need it.
        marked: RefCell<String>,
        /// The key press the input system is looking at.
        press: RefCell<Option<Value>>,
        picked: Cell<Option<usize>>,
    }

    impl Default for Ivars {
        fn default() -> Self {
            let link = Link {
                child: Cell::new(None),
                out: RefCell::new(None),
                pid: 0,
                data: PathBuf::new(),
                seq: Cell::new(0),
                waiting: RefCell::default(),
            };
            Ivars {
                id: 0,
                link: Rc::new(link),
                scale: Cell::new(1.0),
                cursor: Cell::new(None),
                marked: RefCell::default(),
                press: RefCell::new(None),
                picked: Cell::new(None),
            }
        }
    }

    define_class!(
        // SAFETY: NSView may be subclassed, and nothing here needs a Drop.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "DriftServoView"]
        #[ivars = Ivars]
        struct PageView;

        impl PageView {
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                true
            }

            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first(&self) -> bool {
                true
            }

            #[unsafe(method(becomeFirstResponder))]
            fn become_first(&self) -> bool {
                self.tell("focus", json!({ "on": true }));
                true
            }

            #[unsafe(method(resignFirstResponder))]
            fn resign_first(&self) -> bool {
                self.tell("focus", json!({ "on": false }));
                true
            }

            #[unsafe(method(setFrameSize:))]
            fn set_frame_size(&self, size: NSSize) {
                // SAFETY: passes the call on to NSView.
                unsafe {
                    let _: () = msg_send![super(self), setFrameSize: size];
                }
                self.sized();
            }

            #[unsafe(method(viewDidChangeBackingProperties))]
            fn backing_changed(&self) {
                self.sized();
            }

            #[unsafe(method(updateTrackingAreas))]
            fn update_tracking(&self) {
                // Entering, leaving, moving, and only in the active app.
                let options: usize = 0x01 | 0x02 | 0x40 | 0x200;
                // SAFETY: documented calls; the area is kept by the view.
                unsafe {
                    let _: () = msg_send![super(self), updateTrackingAreas];
                    let old: Retained<NSArray<AnyObject>> = msg_send![self, trackingAreas];
                    for a in &old {
                        let _: () = msg_send![self, removeTrackingArea: &*a];
                    }
                    let none: *mut AnyObject = std::ptr::null_mut();
                    let area: *mut AnyObject = msg_send![class(c"NSTrackingArea"), alloc];
                    let area: *mut AnyObject = msg_send![area, initWithRect: self.bounds(), options: options, owner: self, userInfo: none];
                    if let Some(area) = Retained::from_raw(area) {
                        let _: () = msg_send![self, addTrackingArea: &*area];
                    }
                }
            }

            #[unsafe(method(mouseMoved:))]
            fn mouse_moved(&self, e: &NSEvent) {
                self.pointer("move", e, json!({}));
                self.apply_cursor();
            }

            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, e: &NSEvent) {
                self.pointer("move", e, json!({}));
            }

            #[unsafe(method(mouseExited:))]
            fn mouse_exited(&self, _: &NSEvent) {
                self.tell("leave", json!({}));
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, e: &NSEvent) {
                if let Some(w) = self.window() {
                    w.makeFirstResponder(Some(self));
                }
                self.button(e, true);
            }

            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, e: &NSEvent) {
                self.button(e, false);
            }

            #[unsafe(method(rightMouseDown:))]
            fn right_down(&self, e: &NSEvent) {
                self.button(e, true);
            }

            #[unsafe(method(rightMouseUp:))]
            fn right_up(&self, e: &NSEvent) {
                self.button(e, false);
            }

            #[unsafe(method(otherMouseDown:))]
            fn other_down(&self, e: &NSEvent) {
                self.button(e, true);
            }

            #[unsafe(method(otherMouseUp:))]
            fn other_up(&self, e: &NSEvent) {
                self.button(e, false);
            }

            #[unsafe(method(scrollWheel:))]
            fn scroll_wheel(&self, e: &NSEvent) {
                let by = self.ivars().scale.get() * if e.hasPreciseScrollingDeltas() { 1.0 } else { 20.0 };
                self.pointer("wheel", e, json!({ "dx": e.scrollingDeltaX() * by, "dy": e.scrollingDeltaY() * by }));
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, e: &NSEvent) {
                let press = key(e, true);
                if e.modifierFlags().intersects(Mods::Command.union(Mods::Control)) {
                    return self.tell("key", press);
                }
                *self.ivars().press.borrow_mut() = Some(press);
                self.interpretKeyEvents(&NSArray::from_slice(&[e]));
                self.ivars().press.borrow_mut().take();
            }

            #[unsafe(method(keyUp:))]
            fn key_up(&self, e: &NSEvent) {
                self.tell("key", key(e, false));
            }

            #[unsafe(method(copy:))]
            fn copy(&self, _: *mut AnyObject) {
                self.tell("edit", json!({ "what": "copy" }));
            }

            #[unsafe(method(cut:))]
            fn cut(&self, _: *mut AnyObject) {
                self.tell("edit", json!({ "what": "cut" }));
            }

            #[unsafe(method(paste:))]
            fn paste(&self, _: *mut AnyObject) {
                self.tell("edit", json!({ "what": "paste" }));
            }

            #[unsafe(method(selectAll:))]
            fn select_all(&self, _: *mut AnyObject) {
                for down in [true, false] {
                    self.tell("key", json!({ "key": "a", "code": "KeyA", "mods": "m", "down": down, "repeat": false }));
                }
            }

            #[unsafe(method(pickItem:))]
            fn pick_item(&self, item: &AnyObject) {
                // SAFETY: a documented number property of NSMenuItem.
                let tag: isize = unsafe { msg_send![item, tag] };
                self.ivars().picked.set(usize::try_from(tag).ok());
            }
        }

        unsafe impl NSTextInputClient for PageView {
            #[unsafe(method(insertText:replacementRange:))]
            unsafe fn insert_text(&self, text: &AnyObject, _: NSRange) {
                let text = plain(text);
                let composed = !self.ivars().marked.take().is_empty();
                let press = self.ivars().press.borrow_mut().take();
                match press {
                    Some(p) if !composed && p["key"] == text.as_str() => self.tell("key", p),
                    _ => self.tell("compose", json!({ "text": text, "first": !composed, "done": true })),
                }
            }

            #[unsafe(method(doCommandBySelector:))]
            unsafe fn do_command(&self, _: Sel) {
                if let Some(p) = self.ivars().press.borrow_mut().take() {
                    self.tell("key", p);
                }
            }

            #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
            unsafe fn set_marked(&self, text: &AnyObject, _: NSRange, _: NSRange) {
                let text = plain(text);
                let before = self.ivars().marked.replace(text.clone());
                self.ivars().press.borrow_mut().take();
                self.tell("compose", json!({ "text": text, "first": before.is_empty(), "done": text.is_empty() }));
            }

            #[unsafe(method(unmarkText))]
            fn unmark(&self) {
                let text = self.ivars().marked.take();
                if !text.is_empty() {
                    self.tell("compose", json!({ "text": text, "first": false, "done": true }));
                }
            }

            #[unsafe(method(selectedRange))]
            fn selected(&self) -> NSRange {
                NSRange::new(0, 0)
            }

            #[unsafe(method(markedRange))]
            fn marked(&self) -> NSRange {
                match self.ivars().marked.borrow().encode_utf16().count() {
                    0 => NSRange::new(NSNotFound as usize, 0),
                    n => NSRange::new(0, n),
                }
            }

            #[unsafe(method(hasMarkedText))]
            fn has_marked(&self) -> bool {
                !self.ivars().marked.borrow().is_empty()
            }

            #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
            unsafe fn substring(&self, _: NSRange, _: NSRangePointer) -> Option<Retained<NSAttributedString>> {
                None
            }

            #[unsafe(method_id(validAttributesForMarkedText))]
            fn attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
                NSArray::new()
            }

            #[unsafe(method(firstRectForCharacterRange:actualRange:))]
            unsafe fn first_rect(&self, _: NSRange, _: NSRangePointer) -> NSRect {
                // SAFETY: reads where the pointer is, near the text.
                let at: NSPoint = unsafe { msg_send![class(c"NSEvent"), mouseLocation] };
                NSRect::new(at, NSSize::new(1.0, 18.0))
            }

            #[unsafe(method(characterIndexForPoint:))]
            fn index_at(&self, _: NSPoint) -> usize {
                0
            }
        }
    );

    // SAFETY: NSObject's own protocol, which NSView already follows.
    unsafe impl objc2_foundation::NSObjectProtocol for PageView {}

    fn class(name: &std::ffi::CStr) -> &'static AnyClass {
        AnyClass::get(name).expect("part of macOS")
    }

    fn plain(text: &AnyObject) -> String {
        if let Some(t) = text.downcast_ref::<NSAttributedString>() {
            return t.string().to_string();
        }
        text.downcast_ref::<NSString>().map(ToString::to_string).unwrap_or_default()
    }

    /// A key press in the web's terms.
    fn key(e: &NSEvent, down: bool) -> Value {
        const LETTERS: &str = "asdfhgzxcv_bqweryt";
        const NAMED: &[(u16, &str)] = &[
            (36, "Enter"),
            (76, "Enter"),
            (48, "Tab"),
            (51, "Backspace"),
            (53, "Escape"),
            (117, "Delete"),
            (115, "Home"),
            (119, "End"),
            (116, "PageUp"),
            (121, "PageDown"),
            (123, "ArrowLeft"),
            (124, "ArrowRight"),
            (125, "ArrowDown"),
            (126, "ArrowUp"),
            (122, "F1"),
            (120, "F2"),
            (99, "F3"),
            (118, "F4"),
            (96, "F5"),
            (97, "F6"),
            (98, "F7"),
            (100, "F8"),
            (101, "F9"),
            (109, "F10"),
            (103, "F11"),
            (111, "F12"),
        ];
        const MORE: &[(u16, &str)] = &[
            (18, "Digit1"),
            (19, "Digit2"),
            (20, "Digit3"),
            (21, "Digit4"),
            (23, "Digit5"),
            (22, "Digit6"),
            (26, "Digit7"),
            (28, "Digit8"),
            (25, "Digit9"),
            (29, "Digit0"),
            (31, "KeyO"),
            (32, "KeyU"),
            (34, "KeyI"),
            (35, "KeyP"),
            (37, "KeyL"),
            (38, "KeyJ"),
            (40, "KeyK"),
            (45, "KeyN"),
            (46, "KeyM"),
            (49, "Space"),
            (24, "Equal"),
            (27, "Minus"),
            (30, "BracketRight"),
            (33, "BracketLeft"),
            (39, "Quote"),
            (41, "Semicolon"),
            (42, "Backslash"),
            (43, "Comma"),
            (44, "Slash"),
            (47, "Period"),
            (50, "Backquote"),
        ];
        let (n, flags) = (e.keyCode(), e.modifierFlags());
        let named = NAMED.iter().find(|k| k.0 == n).map(|k| k.1);
        let code = match named.or_else(|| MORE.iter().find(|k| k.0 == n).map(|k| k.1)) {
            Some(c) => c.to_string(),
            None => {
                LETTERS.chars().nth(n.into()).filter(|c| *c != '_').map_or_else(String::new, |c| format!("Key{}", c.to_ascii_uppercase()))
            }
        };
        let held = flags.intersects(Mods::Command.union(Mods::Control));
        let typed = if held { e.charactersIgnoringModifiers() } else { e.characters() };
        let typed = typed.map(|t| t.to_string()).unwrap_or_default();
        let mods: String = [(Mods::Shift, 's'), (Mods::Control, 'c'), (Mods::Option, 'a'), (Mods::Command, 'm')]
            .iter()
            .filter(|(f, _)| flags.contains(*f))
            .map(|(_, c)| c)
            .collect();
        json!({ "key": named.map_or(typed, Into::into), "code": code, "mods": mods, "down": down, "repeat": down && e.isARepeat() })
    }

    impl PageView {
        fn tell(&self, what: &str, mut v: Value) {
            v["id"] = self.ivars().id.into();
            self.ivars().link.send(what, v);
        }

        fn pixels(&self) -> (u32, u32) {
            let (s, by) = (self.bounds().size, self.ivars().scale.get());
            ((s.width * by).round().max(1.0) as u32, (s.height * by).round().max(1.0) as u32)
        }

        fn sized(&self) {
            if let Some(w) = self.window() {
                self.ivars().scale.set(w.backingScaleFactor());
            }
            let (w, h) = self.pixels();
            self.tell("size", json!({ "w": w, "h": h, "scale": self.ivars().scale.get() }));
        }

        fn pointer(&self, what: &str, e: &NSEvent, mut v: Value) {
            let at = self.convertPoint_fromView(e.locationInWindow(), None);
            let by = self.ivars().scale.get();
            v["x"] = json!(at.x * by);
            v["y"] = json!(at.y * by);
            self.tell(what, v);
        }

        fn button(&self, e: &NSEvent, down: bool) {
            self.pointer("button", e, json!({ "button": e.buttonNumber(), "down": down }));
        }

        /// Shows what the engine draws, by the number it gave.
        fn host(&self, number: u32) {
            let Some(kind) = AnyClass::get(c"CALayerHost") else { return };
            // SAFETY: the class browsers use to show another process's layer.
            unsafe {
                let layer: *mut AnyObject = msg_send![self, layer];
                let host: Retained<AnyObject> = msg_send![kind, new];
                let _: () = msg_send![&host, setContextId: number];
                let _: () = msg_send![layer, addSublayer: &*host];
            }
        }

        fn set_cursor(&self, name: &str) {
            let c = match name {
                "Pointer" => "pointingHandCursor",
                "Text" => "IBeamCursor",
                "VerticalText" => "IBeamCursorForVerticalLayout",
                "Crosshair" | "Cell" => "crosshairCursor",
                "Grab" | "AllScroll" | "Move" => "openHandCursor",
                "Grabbing" => "closedHandCursor",
                "NotAllowed" | "NoDrop" => "operationNotAllowedCursor",
                "EResize" | "WResize" | "EwResize" | "ColResize" => "resizeLeftRightCursor",
                "NResize" | "SResize" | "NsResize" | "RowResize" => "resizeUpDownCursor",
                "Alias" => "dragLinkCursor",
                "Copy" => "dragCopyCursor",
                "ContextMenu" => "contextualMenuCursor",
                _ => "arrowCursor",
            };
            self.ivars().cursor.set(Some(c));
            self.apply_cursor();
        }

        fn apply_cursor(&self) {
            let Some(name) = self.ivars().cursor.get() else { return };
            // SAFETY: documented class methods of NSCursor, all without arguments,
            // set only while the pointer is over this view in the active window.
            unsafe {
                let Some(w) = self.window().filter(|w| w.isKeyWindow()) else { return };
                let at = self.convertPoint_fromView(w.mouseLocationOutsideOfEventStream(), None);
                let (b, inside) = (self.bounds().size, at.x >= 0.0 && at.y >= 0.0);
                if inside && at.x < b.width && at.y < b.height {
                    let c: Retained<AnyObject> =
                        msg_send![class(c"NSCursor"), performSelector: Sel::register(&std::ffi::CString::new(name).expect("plain text"))];
                    let _: () = msg_send![&c, set];
                }
            }
        }

        /// Shows a page's menu or question, and returns what was chosen.
        fn ask(&self, kind: &str, with: &Value) -> Value {
            match kind {
                "menu" | "list" => self.menu(kind == "list", with),
                "files" => self.files(with),
                _ => self.dialog(kind, with),
            }
        }

        fn menu(&self, list: bool, with: &Value) -> Value {
            let items: Vec<&Value> = with["items"].as_array().into_iter().flatten().collect();
            let by = self.ivars().scale.get();
            let at = |i: usize| with["at"][i].as_f64().unwrap_or(0.0) / by;
            self.ivars().picked.set(None);
            // SAFETY: documented AppKit menu calls; the menu lives through them.
            unsafe {
                let menu: Retained<AnyObject> = msg_send![class(c"NSMenu"), new];
                let _: () = msg_send![&menu, setAutoenablesItems: false];
                let mut now: Option<Retained<AnyObject>> = None;
                for (i, v) in items.iter().enumerate() {
                    let item: Retained<AnyObject> = if v.is_null() {
                        msg_send![class(c"NSMenuItem"), separatorItem]
                    } else {
                        let title = NSString::from_str(v["label"].as_str().unwrap_or(""));
                        let item: Retained<AnyObject> = msg_send![class(c"NSMenuItem"), new];
                        let _: () = msg_send![&item, setTitle: &*title];
                        let _: () = msg_send![&item, setAction: sel!(pickItem:)];
                        let _: () = msg_send![&item, setTarget: self];
                        let _: () = msg_send![&item, setTag: i as isize];
                        let _: () = msg_send![&item, setEnabled: v["on"] == true];
                        item
                    };
                    if list && with["now"].as_array().is_some_and(|n| !v["id"].is_null() && n.contains(&v["id"])) {
                        let _: () = msg_send![&item, setState: 1isize];
                        now = Some(item.clone());
                    }
                    let _: () = msg_send![&menu, addItem: &*item];
                }
                let point = NSPoint::new(at(0), if list { at(1) } else { at(1) + at(3) });
                let first = now.as_deref().map_or(std::ptr::null(), std::ptr::from_ref);
                let _: bool = msg_send![&menu, popUpMenuPositioningItem: first, atLocation: point, inView: self];
            }
            match self.ivars().picked.take().and_then(|i| Some((i, items.get(i)?))) {
                Some((_, v)) if list => v["id"].clone(),
                Some((i, _)) => json!(i),
                None => Value::Null,
            }
        }

        fn dialog(&self, kind: &str, with: &Value) -> Value {
            // SAFETY: documented NSAlert and NSTextField calls.
            unsafe {
                let alert: Retained<AnyObject> = msg_send![class(c"NSAlert"), new];
                let _: () = msg_send![&alert, setMessageText: &*NSString::from_str("This page says")];
                let _: () = msg_send![&alert, setInformativeText: &*NSString::from_str(with["text"].as_str().unwrap_or(""))];
                let _: Retained<AnyObject> = msg_send![&alert, addButtonWithTitle: &*NSString::from_str("OK")];
                if kind != "alert" {
                    let _: Retained<AnyObject> = msg_send![&alert, addButtonWithTitle: &*NSString::from_str("Cancel")];
                }
                let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 24.0));
                let field: *mut AnyObject = msg_send![class(c"NSTextField"), alloc];
                let field: *mut AnyObject = msg_send![field, initWithFrame: frame];
                let Some(field) = Retained::from_raw(field) else { return Value::Null };
                if kind == "prompt" {
                    let _: () = msg_send![&field, setStringValue: &*NSString::from_str(with["value"].as_str().unwrap_or(""))];
                    let _: () = msg_send![&alert, setAccessoryView: &*field];
                }
                let answer: isize = msg_send![&alert, runModal];
                let yes = answer == 1000;
                if kind != "prompt" {
                    return yes.into();
                }
                let text: Retained<NSString> = msg_send![&field, stringValue];
                if yes { text.to_string().into() } else { Value::Null }
            }
        }

        /// Copies the chosen files to where the engine may read them; it can
        /// see nothing else of the person's.
        fn files(&self, with: &Value) -> Value {
            let paths: Vec<String> = unsafe {
                // SAFETY: documented NSOpenPanel calls.
                let panel: Retained<AnyObject> = msg_send![class(c"NSOpenPanel"), openPanel];
                let _: () = msg_send![&panel, setAllowsMultipleSelection: with["many"] == true];
                let answer: isize = msg_send![&panel, runModal];
                let urls: Retained<NSArray<AnyObject>> = msg_send![&panel, URLs];
                if answer != 1 {
                    return Value::Null;
                }
                urls.iter()
                    .filter_map(|u| {
                        let path: Option<Retained<NSString>> = msg_send![&*u, path];
                        Some(path?.to_string())
                    })
                    .collect()
            };
            let dir = self.ivars().link.data.join("uploads");
            let _ = std::fs::create_dir_all(&dir);
            let copied = paths.iter().filter_map(|p| {
                let to = crate::downloads::free_path(&dir, &Path::new(p).file_name()?.to_string_lossy());
                std::fs::copy(p, &to).ok()?;
                Some(to.to_string_lossy().into_owned())
            });
            copied.collect::<Vec<_>>().into()
        }
    }

    // The input system is given the view as this protocol.
    const _: fn(&PageView) -> &ProtocolObject<dyn NSTextInputClient> = |v| ProtocolObject::from_ref(v);
}

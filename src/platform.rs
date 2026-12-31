//! The few things macOS and Windows do differently.

use crate::downloads::command;
use std::path::Path;
use tao::window::{Window, WindowBuilder};
use wry::{WebView, WebViewBuilder};

/// What a process of the app does.
#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(windows, allow(dead_code))]
pub enum Kind {
    App,
    Page,
    Graphics,
    Network,
    Other,
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;
    use block2::RcBlock;
    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem as P, Submenu, accelerator::Accelerator};
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2::{
        ffi, msg_send,
        runtime::{AnyClass, AnyObject, Imp, MessageReceiver, Sel},
        sel,
    };
    use objc2_foundation::{NSPoint, NSRect, NSUUID};
    use objc2_web_kit::{WKWebViewConfiguration, WKWebsiteDataStore};
    use std::os::unix::process::CommandExt;
    use std::{cell::RefCell, collections::HashMap, sync::Arc};
    use tao::platform::macos::{WindowBuilderExtMacOS, WindowExtMacOS};
    use wry::{BackgroundThrottlingPolicy, WebViewBuilderExtDarwin, WebViewBuilderExtMacos, WebViewExtDarwin, WebViewExtMacOS};

    /// The system engine is Safari's, but it leaves the version out, which
    /// makes some sites treat it as unsupported.
    const AGENT: &str =
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

    /// Shortcuts come from the menu bar here.
    pub const KEYS_JS: &str = "";
    const BUTTONS: tao::dpi::LogicalPosition<f64> = tao::dpi::LogicalPosition::new(14.0, 25.0);

    pub fn window_options(b: WindowBuilder) -> WindowBuilder {
        b.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true).with_traffic_light_inset(BUTTONS)
    }

    thread_local! {
        static POOL: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
        static BLOCKER: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    }

    /// Asks the system to take freed memory back instead of keeping it ready.
    /// Reading uBlock Origin's lists frees over 100 MB, which would otherwise
    /// stay with the app. This is read before a program starts, so the app
    /// starts itself again, as the same process.
    ///
    /// Light pages are set the same way. The system hands anything named
    /// __XPC_ on to the page processes. There, it makes the script engine skip
    /// its last and largest compile stage. An engine that stops knowing the
    /// name ignores it. The engine's small-memory mode (forceMiniVMMode) saves
    /// more, but scrolling YouTube then takes about twice the processor time.
    pub fn start_lean(light: bool) {
        const NAME: &str = "MallocSpaceEfficient";
        const LIGHT: (&str, &str) = ("__XPC_JSC_useFTLJIT", "0");
        if std::env::var_os(NAME).is_none()
            && let Ok(me) = std::env::current_exe()
        {
            let mut again = std::process::Command::new(me);
            again.args(std::env::args_os().skip(1)).env(NAME, "1");
            if light {
                again.env(LIGHT.0, LIGHT.1);
            }
            let error = again.exec();
            eprintln!("could not start again with less memory: {error}");
        }
    }

    /// Every web view shares one process pool with the memory-for-speed extras
    /// turned off: no spare process kept ready, none kept after use, and no
    /// previous pages held in memory.
    fn engine(store: Option<[u8; 16]>) -> Retained<WKWebViewConfiguration> {
        let mtm = MainThreadMarker::new().expect("web views are made on the main thread");
        // SAFETY: standard constructors; the private switches are checked for
        // before use, so a system without them just keeps its defaults.
        unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let data = match store {
                Some(id) => WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(id), mtm),
                None => WKWebsiteDataStore::nonPersistentDataStore(mtm),
            };
            config.setWebsiteDataStore(&data);
            let pool = POOL.with_borrow_mut(|p| {
                if p.is_none() {
                    *p = lean_pool();
                }
                p.clone()
            });
            if let Some(pool) = pool {
                let _: () = msg_send![&config, setProcessPool: &*pool];
            }
            config
        }
    }

    unsafe fn lean_pool() -> Option<Retained<AnyObject>> {
        let options = AnyClass::get(c"_WKProcessPoolConfiguration")?;
        let class = AnyClass::get(c"WKProcessPool")?;
        class.instance_method(sel!(_initWithConfiguration:))?;
        unsafe {
            let o: Retained<AnyObject> = msg_send![options, new];
            if options.instance_method(sel!(setPrewarmsProcessesAutomatically:)).is_some() {
                let _: () = msg_send![&o, setPrewarmsProcessesAutomatically: false];
            }
            if options.instance_method(sel!(setUsesWebProcessCache:)).is_some() {
                let _: () = msg_send![&o, setUsesWebProcessCache: false];
            }
            if options.instance_method(sel!(setPageCacheEnabled:)).is_some() {
                let _: () = msg_send![&o, setPageCacheEnabled: false];
            }
            let raw: *mut AnyObject = msg_send![class, alloc];
            let raw: *mut AnyObject = msg_send![raw, _initWithConfiguration: &*o];
            Retained::from_raw(raw)
        }
    }

    /// Interfaces of further windows share the first one's process.
    pub fn ui_options<'a>(b: WebViewBuilder<'a>, _block: bool, other: Option<&WebView>, gone: impl Fn() + 'static) -> WebViewBuilder<'a> {
        let config = engine(None);
        if let Some(other) = other {
            let view = other.webview();
            let view: &AnyObject = &view;
            // SAFETY: documented calls, and one switch that is checked for
            // first. Both views must use the same store, so it is copied.
            unsafe {
                let theirs: Retained<AnyObject> = msg_send![view, configuration];
                let store: Retained<AnyObject> = msg_send![&theirs, websiteDataStore];
                let _: () = msg_send![&config, setWebsiteDataStore: &*store];
                let known: bool = msg_send![&config, respondsToSelector: sel!(_setRelatedWebView:)];
                if known {
                    let _: () = msg_send![&config, _setRelatedWebView: view];
                }
            }
        }
        // See-through, so the window's own color shows around the pages.
        b.with_on_web_content_process_terminate_handler(gone).with_webview_configuration(config).with_transparent(true)
    }

    fn nsstring(s: &str) -> Retained<objc2_foundation::NSString> {
        objc2_foundation::NSString::from_str(s)
    }

    /// Compiles the block list once; the system then keeps it on disk and maps
    /// it into page processes, so it costs next to no memory.
    pub fn prepare_blocker(ready: impl Fn() + 'static) {
        let rules: Vec<_> = crate::blocked_hosts()
            .map(|h| {
                let host = h.replace('.', "\\.");
                serde_json::json!({
                    "trigger": { "url-filter": format!("^https?://([^/]+\\.)?{host}[/:]"), "load-type": ["third-party"] },
                    "action": { "type": "block" }
                })
            })
            .collect();
        let done = RcBlock::new(move |list: *mut AnyObject, error: *mut AnyObject| {
            // SAFETY: WebKit passes a valid list or null, on the main thread.
            match unsafe { Retained::retain(list) } {
                Some(l) => {
                    BLOCKER.set(Some(l));
                    ready();
                }
                None => eprintln!("ad blocking could not start (error object {error:?})"),
            }
        });
        // SAFETY: documented WebKit calls with matching argument types.
        unsafe {
            let class = AnyClass::get(c"WKContentRuleListStore").expect("WebKit");
            let store: *mut AnyObject = msg_send![class, defaultStore];
            let (id, text) = (nsstring("drift-ads"), nsstring(&serde_json::Value::from(rules).to_string()));
            let _: () =
                msg_send![store, compileContentRuleListForIdentifier: &*id, encodedContentRuleList: &*text, completionHandler: &*done];
        }
    }

    pub fn set_blocking(v: &WebView, on: bool) {
        let manager = v.manager();
        let manager: &AnyObject = &manager;
        // SAFETY: documented WKUserContentController calls.
        unsafe {
            let _: () = msg_send![manager, removeAllContentRuleLists];
            if let Some(l) = BLOCKER.with_borrow(Clone::clone).filter(|_| on) {
                let _: () = msg_send![manager, addContentRuleList: &*l];
            }
        }
    }

    /// A sleeping tab's back and forward history.
    pub type Saved = Retained<AnyObject>;

    pub fn save_history(v: &WebView) -> Option<Saved> {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: a documented property, available since macOS 12.
        unsafe { msg_send![view, interactionState] }
    }

    /// Returns true if this also loads the page.
    pub fn restore_history(v: &WebView, s: &Saved) -> bool {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: as above; the value came from the same property.
        unsafe {
            let _: () = msg_send![view, setInteractionState: &**s];
        }
        true
    }

    pub fn copy_command() -> std::process::Command {
        command("/usr/bin/pbcopy")
    }

    pub fn tab_options<'a>(b: WebViewBuilder<'a>, store: [u8; 16], _block: bool, crashed: impl Fn() + 'static) -> WebViewBuilder<'a> {
        let config = engine(Some(store));
        // SAFETY: a plain property.
        let data = unsafe { config.websiteDataStore() };
        crate::webext::attach(&config, store, &data);
        b.with_user_agent(AGENT)
            .with_webview_configuration(config)
            .with_background_throttling(BackgroundThrottlingPolicy::Suspend)
            .with_on_web_content_process_terminate_handler(crashed)
    }

    pub fn round(v: &WebView, radius: f64, _w: f64, _h: f64, _scale: f64) {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: standard NSView and CALayer calls, on the main thread.
        unsafe {
            let _: () = msg_send![view, setWantsLayer: true];
            let layer: *mut AnyObject = msg_send![view, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: radius];
                let _: () = msg_send![layer, setMasksToBounds: true];
            }
        }
    }

    pub fn background(_: &WebView, _: bool) {}

    /// The system's magnifier, which can read any pixel on the screen. The
    /// app itself never sees the screen, only the color that was chosen.
    pub fn pick_color(done: impl Fn(String) + 'static) {
        // SAFETY: documented AppKit calls on the main thread; the sampler
        // stays alive inside its own answer.
        unsafe {
            let Some(class) = AnyClass::get(c"NSColorSampler") else { return };
            let sampler: Retained<AnyObject> = msg_send![class, new];
            let keep = sampler.clone();
            let answer = RcBlock::new(move |color: *mut AnyObject| {
                let _ = &keep;
                if !color.is_null() {
                    done(hex(color));
                }
            });
            let _: () = msg_send![&sampler, showSamplerWithSelectionHandler: &*answer];
        }
    }

    /// `color` must be a valid NSColor.
    unsafe fn hex(color: *mut AnyObject) -> String {
        unsafe {
            let space: Retained<AnyObject> = msg_send![AnyClass::get(c"NSColorSpace").expect("AppKit"), sRGBColorSpace];
            let c: Option<Retained<AnyObject>> = msg_send![color, colorUsingColorSpace: &*space];
            let Some(c) = c else { return "#000000".into() };
            let [r, g, b]: [f64; 3] = [msg_send![&c, redComponent], msg_send![&c, greenComponent], msg_send![&c, blueComponent]];
            let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
        }
    }

    #[test]
    fn colors_are_written_as_hex() {
        unsafe {
            let c: Retained<AnyObject> =
                msg_send![AnyClass::get(c"NSColor").unwrap(), colorWithSRGBRed: 1.0f64, green: 0.5f64, blue: 0.0f64, alpha: 1.0f64];
            assert_eq!(hex(Retained::as_ptr(&c).cast_mut()), "#ff8000");
        }
    }

    /// Fades the page behind a preview.
    pub fn dim(v: &WebView, on: bool) {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: a standard NSView property, set on the main thread.
        unsafe {
            let _: () = msg_send![view, setAlphaValue: if on { 0.3f64 } else { 1.0 }];
        }
    }

    thread_local! {
        /// Which key belongs to which web view, by address.
        static KEYS: RefCell<HashMap<usize, [u8; 16]>> = RefCell::default();
    }

    extern "C-unwind" fn crypto_key(_: *mut AnyObject, _: Sel, view: *mut AnyObject) -> *mut AnyObject {
        let key = KEYS.with_borrow(|k| k.get(&(view as usize)).copied());
        let Some(key) = key else { return std::ptr::null_mut() };
        // SAFETY: NSData copies the bytes before this returns.
        unsafe {
            let data = AnyClass::get(c"NSData").expect("Foundation");
            msg_send![data, dataWithBytes: key.as_ptr().cast::<std::ffi::c_void>(), length: key.len()]
        }
    }

    /// Gives the engine a key of our own for sites' saved encryption keys.
    /// Otherwise it keeps one in the login Keychain, and macOS asks for the
    /// user's password whenever the app has been rebuilt.
    pub fn use_crypto_key(v: &WebView, key: [u8; 16]) {
        let view = v.webview();
        let view: &AnyObject = &view;
        KEYS.with_borrow_mut(|k| k.insert(std::ptr::from_ref(view) as usize, key));
        // SAFETY: adds one method, with the signature WebKit documents, to the
        // delegate's class. Setting the delegate again makes WebKit notice it.
        unsafe {
            let delegate: *mut AnyObject = msg_send![view, navigationDelegate];
            if delegate.is_null() {
                return;
            }
            let imp: Imp = std::mem::transmute(crypto_key as extern "C-unwind" fn(_, _, _) -> _);
            let class = ffi::object_getClass(delegate).cast_mut();
            ffi::class_addMethod(class, sel!(_webCryptoMasterKeyForWebView:), imp, c"@@:@".as_ptr());
            let _: () = msg_send![view, setNavigationDelegate: delegate];
        }
    }

    pub fn footprint(pid: i32) -> u64 {
        // SAFETY: the struct is plain numbers and matches the version asked for.
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let ok = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut info).cast()) == 0;
            if ok { info.ri_phys_footprint } else { 0 }
        }
    }

    fn pid_of(v: &WebView, which: Sel) -> i32 {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: an integer property, checked for before use.
        unsafe {
            let has: bool = msg_send![view, respondsToSelector: which];
            if !has {
                return 0;
            }
            let get: unsafe extern "C-unwind" fn(*const AnyObject, Sel) -> i32 =
                std::mem::transmute(ffi::objc_msgSend as unsafe extern "C-unwind" fn());
            get(view, which)
        }
    }

    /// The process a page runs in.
    /// Ends the process that shows a view, even when it no longer answers.
    pub fn end_page(v: &WebView) {
        let pid = page_pid(v);
        if pid > 0 {
            // SAFETY: a plain signal to a process that works for this app.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }

    pub fn page_pid(v: &WebView) -> i32 {
        pid_of(v, sel!(_webProcessIdentifier))
    }

    /// Every process the system runs for this app: what Activity Monitor lists
    /// under several names. The system keeps track of who each one works for.
    /// Started from a terminal the app works for that instead, and then only
    /// the processes the views know of are found.
    pub fn family<'a>(views: impl Iterator<Item = &'a WebView>) -> Vec<(i32, Kind)> {
        type Responsible = unsafe extern "C" fn(i32) -> i32;
        let me = std::process::id() as i32;
        // SAFETY: the function takes and returns a process id, and is checked
        // for before use.
        let responsible: Option<Responsible> = unsafe {
            let f = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr());
            (!f.is_null()).then(|| std::mem::transmute(f))
        };
        let mut all: HashMap<i32, Kind> = HashMap::from([(me, Kind::App)]);
        for v in views {
            all.insert(page_pid(v), Kind::Page);
            all.insert(pid_of(v, sel!(_gpuProcessIdentifier)), Kind::Graphics);
            all.insert(pid_of(v, sel!(_networkProcessIdentifier)), Kind::Network);
        }
        if let Some(f) = responsible.filter(|f| unsafe { f(me) } == me) {
            let mut pids = vec![0i32; 4096];
            // SAFETY: the buffer is as long as is said, in bytes.
            let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
            pids.truncate(n.max(0) as usize);
            for pid in pids {
                if pid > 0 && !all.contains_key(&pid) && unsafe { f(pid) } == me {
                    let mut path = [0u8; 4096];
                    // SAFETY: as above.
                    let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
                    let path = String::from_utf8_lossy(&path[..n.max(0) as usize]).into_owned();
                    let kind = if path.ends_with("WebKit.WebContent") { Kind::Page } else { Kind::Other };
                    all.insert(pid, kind);
                }
            }
        }
        all.into_iter().filter(|(p, _)| *p > 0).collect()
    }

    /// The interface is see-through here, so nothing needs cutting out.
    pub fn cut_out(_: &WebView, _: Option<[[f64; 4]; 2]>, _: f64) {}

    /// Moves the interface above or below the pages.
    pub fn raise(v: &WebView, above: bool, shadow: bool) {
        let view = v.webview();
        let view: &AnyObject = &view;
        let place: isize = if above { 1 } else { -1 };
        // SAFETY: documented AppKit calls on live views, on the main thread.
        // Adding a view that is already there only changes its order.
        unsafe {
            let parent: *mut AnyObject = msg_send![view, superview];
            if !parent.is_null() {
                let none: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![parent, addSubview: view, positioned: place, relativeTo: none];
            }
            let _: () = msg_send![view, setWantsLayer: true];
            let layer: *mut AnyObject = msg_send![view, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setShadowOpacity: if shadow { 0.35f32 } else { 0.0 }];
                let _: () = msg_send![layer, setShadowRadius: 14.0f64];
                let _: () = msg_send![layer, setMasksToBounds: false];
            }
        }
    }

    /// The system moves the sidebar by itself, in step with the screen and
    /// also while this app is busy.
    pub const GLIDES: bool = true;

    /// The layers that move with the sidebar: its own and the window buttons'.
    fn gliding(v: &WebView, w: &Window) -> [*mut AnyObject; 2] {
        let view = v.webview();
        let view: &AnyObject = &view;
        let win = w.ns_window() as *mut AnyObject;
        // SAFETY: documented AppKit calls on live views, on the main thread;
        // messages to null answer null.
        unsafe {
            let button: *mut AnyObject = msg_send![win, standardWindowButton: 0usize];
            let bar: *mut AnyObject = if button.is_null() { button } else { msg_send![button, superview] };
            [msg_send![view, layer], if bar.is_null() { bar } else { msg_send![bar, layer] }]
        }
    }

    /// Slides the sidebar, which already stands in its open place, from one
    /// distance to another. It stays there until `glide_end`.
    pub fn glide(v: &WebView, w: &Window, from: f64, to: f64, secs: f64) {
        let Some(class) = AnyClass::get(c"CABasicAnimation") else { return };
        let Some(curve) = AnyClass::get(c"CAMediaTimingFunction") else { return };
        let number = |n: f64| -> Retained<AnyObject> {
            // SAFETY: a documented constructor.
            unsafe { msg_send![AnyClass::get(c"NSNumber").expect("Foundation"), numberWithDouble: n] }
        };
        for layer in gliding(v, w).into_iter().filter(|l| !l.is_null()) {
            // SAFETY: documented Core Animation calls on a live layer.
            unsafe {
                let a: Retained<AnyObject> = msg_send![class, animationWithKeyPath: &*nsstring("transform.translation.x")];
                // The same curve as `Slide::at`.
                let points = (0.215f32, 0.61f32, 0.355f32, 1.0f32);
                let ease: *mut AnyObject = curve.send_message(sel!(functionWithControlPoints::::), points);
                let _: () = msg_send![&a, setFromValue: &*number(from)];
                let _: () = msg_send![&a, setToValue: &*number(to)];
                let _: () = msg_send![&a, setDuration: secs];
                let _: () = msg_send![&a, setTimingFunction: ease];
                let _: () = msg_send![&a, setFillMode: &*nsstring("both")];
                let _: () = msg_send![&a, setRemovedOnCompletion: false];
                let _: () = msg_send![layer, addAnimation: &*a, forKey: &*nsstring("glide")];
            }
        }
    }

    pub fn glide_end(v: &WebView, w: &Window) {
        for layer in gliding(v, w).into_iter().filter(|l| !l.is_null()) {
            // SAFETY: as above.
            unsafe {
                let _: () = msg_send![layer, removeAnimationForKey: &*nsstring("glide")];
            }
        }
    }

    /// Where the sidebar and the window buttons are drawn right now.
    #[cfg(debug_assertions)]
    pub fn glide_now(v: &WebView, w: &Window) -> Vec<f64> {
        gliding(v, w)
            .into_iter()
            .map(|layer| {
                if layer.is_null() {
                    return f64::NAN;
                }
                // SAFETY: as above.
                unsafe {
                    let drawn: *mut AnyObject = msg_send![layer, presentationLayer];
                    if drawn.is_null() {
                        return f64::NAN;
                    }
                    let x: Option<Retained<AnyObject>> = msg_send![drawn, valueForKeyPath: &*nsstring("transform.translation.x")];
                    x.map_or(f64::NAN, |x| msg_send![&x, doubleValue])
                }
            })
            .collect()
    }

    /// Starts without a Dock icon and without taking over from other apps.
    pub fn stay_back<T>(e: &mut tao::event_loop::EventLoop<T>) {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        e.set_activation_policy(ActivationPolicy::Accessory);
        e.set_activate_ignoring_other_apps(false);
        // Otherwise the system slows down apps whose windows are covered.
        // SAFETY: documented calls; the returned token is kept for good.
        unsafe {
            let info: Retained<AnyObject> = msg_send![AnyClass::get(c"NSProcessInfo").expect("Foundation"), processInfo];
            let user_work = 0x00FF_FFFFu64 & !(1 << 20);
            let token: Retained<AnyObject> =
                msg_send![&info, beginActivityWithOptions: user_work, reason: &*nsstring("Running in the background")];
            std::mem::forget(token);
        }
    }

    pub fn can_go_back(v: &WebView) -> bool {
        let view = v.webview();
        let view: &AnyObject = &view;
        // SAFETY: a documented property.
        unsafe { msg_send![view, canGoBack] }
    }

    /// Keeps a test window out of the way of whoever uses the computer.
    #[cfg(debug_assertions)]
    pub fn ghost(w: &Window) {
        let win = w.ns_window() as *mut AnyObject;
        // SAFETY: documented setters on this app's own window.
        unsafe {
            let _: () = msg_send![win, setAlphaValue: 0.0f64];
            let _: () = msg_send![win, setIgnoresMouseEvents: true];
        }
    }

    /// Saves what the interface shows, for tests.
    #[cfg(debug_assertions)]
    pub fn test_shot(ui: &WebView, path: &str) {
        let (view, path) = (ui.webview(), path.to_string());
        let view: &AnyObject = &view;
        let done = block2::RcBlock::new(move |image: *mut AnyObject, _: *mut AnyObject| {
            // SAFETY: documented AppKit calls on the picture just made.
            unsafe {
                if image.is_null() {
                    return println!("shot none");
                }
                let data: Retained<AnyObject> = msg_send![image, TIFFRepresentation];
                let ok: bool = msg_send![&data, writeToFile: &*nsstring(&path), atomically: true];
                println!("shot {ok}");
            }
        });
        // SAFETY: a documented WebKit call; no configuration means all of it.
        unsafe {
            let _: () = msg_send![view, takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(), completionHandler: &*done];
        }
    }

    /// Sends real input to a window that is not in front, for tests:
    /// `click x y`, `middle x y`, `scroll x y dy`, `type text`, `key code text flags`.
    #[cfg(debug_assertions)]
    pub fn test_input(w: &Window, line: &str) {
        let win = w.ns_window() as *mut AnyObject;
        let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
        let n: Vec<f64> = rest.split(' ').filter_map(|v| v.parse().ok()).collect();
        let event = AnyClass::get(c"NSEvent").expect("AppKit");
        let height = w.inner_size().to_logical::<f64>(w.scale_factor()).height;
        // SAFETY: documented event constructors, given to this app's own window.
        unsafe {
            let number: isize = msg_send![win, windowNumber];
            let none: *mut AnyObject = std::ptr::null_mut();
            let mouse = |kind: usize| {
                let at = NSPoint::new(n[0], height - n[1]);
                let e: Retained<AnyObject> = msg_send![event, mouseEventWithType: kind, location: at, modifierFlags: 0usize, timestamp: 0.0f64,
                    windowNumber: number, context: none, eventNumber: 0isize, clickCount: 1isize, pressure: 1.0f32];
                e
            };
            let send = |e: &AnyObject| {
                let _: () = msg_send![win, sendEvent: e];
            };
            let key = |code: u16, text: &str, flags: usize| {
                let text = if code == 36 { "\r" } else { text };
                for kind in [10usize, 11] {
                    let t = nsstring(text);
                    let e: Retained<AnyObject> = msg_send![event, keyEventWithType: kind, location: NSPoint::new(0.0, 0.0), modifierFlags: flags,
                        timestamp: 0.0f64, windowNumber: number, context: none, characters: &*t, charactersIgnoringModifiers: &*t, isARepeat: false, keyCode: code];
                    send(&e);
                }
            };
            match what {
                "click" => {
                    // A window in the back ignores clicks, so the view gets them.
                    let content: *mut AnyObject = msg_send![win, contentView];
                    let hit: *mut AnyObject = msg_send![content, hitTest: NSPoint::new(n[0], height - n[1])];
                    let _: () = msg_send![hit, mouseDown: &*mouse(1)];
                    let _: () = msg_send![hit, mouseUp: &*mouse(2)];
                }
                "move" => send(&mouse(5)),
                "type" => rest.chars().for_each(|c| key(if c == ' ' { 49 } else { 0 }, &c.to_string(), 0)),
                "key" => {
                    key(n[0] as u16, rest.split(' ').nth(1).unwrap_or(""), rest.split(' ').nth(2).and_then(|f| f.parse().ok()).unwrap_or(0))
                }
                "size" => w.set_inner_size(tao::dpi::LogicalSize::new(n[0], n[1])),
                "scroll" => {
                    unsafe extern "C" {
                        fn CGEventCreateScrollWheelEvent2(s: *const u8, units: u32, count: u32, a: i32, b: i32, c: i32) -> *mut u8;
                        fn CGEventSetLocation(e: *mut u8, at: NSPoint);
                    }
                    let raw = CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 1, n[2] as i32, 0, 0);
                    CGEventSetLocation(raw, NSPoint::new(n[0], n[1]));
                    let make: unsafe extern "C-unwind" fn(*const AnyClass, Sel, *mut u8) -> *mut AnyObject =
                        std::mem::transmute(ffi::objc_msgSend as unsafe extern "C-unwind" fn());
                    let e = make(event, sel!(eventWithCGEvent:), raw);
                    let content: *mut AnyObject = msg_send![win, contentView];
                    let at = NSPoint::new(n[0], height - n[1]);
                    let hit: *mut AnyObject = msg_send![content, hitTest: at];
                    let _: () = msg_send![hit, scrollWheel: e];
                }
                _ => {}
            }
        }
    }

    /// Keeps a page drawing while its window is covered.
    pub fn keep_drawing(v: &WebView) {
        let view = v.webview();
        let view: &AnyObject = &view;
        let sel = sel!(_setWindowOcclusionDetectionEnabled:);
        // SAFETY: only sent when the system has this switch.
        unsafe {
            let known: bool = msg_send![view, respondsToSelector: sel];
            if known {
                let _: () = msg_send![view, _setWindowOcclusionDetectionEnabled: false];
            }
        }
    }

    /// Shows the window behind every other one.
    pub fn show_behind(w: &Window) {
        let win = w.ns_window() as *mut AnyObject;
        let none: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: a documented call on this app's own live window.
        unsafe {
            let _: () = msg_send![win, orderBack: none];
        }
    }

    /// Shows or hides the window's own buttons and puts them where the sidebar
    /// is. The window toolkit only remembers a position until the window's
    /// bare background is drawn, which the interface covers, so they are also
    /// placed here.
    pub fn window_buttons(w: &Window, visible: bool, shift: f64) {
        let at = tao::dpi::LogicalPosition::new(BUTTONS.x + shift, BUTTONS.y);
        w.set_traffic_light_inset(at);
        let win = w.ns_window() as *mut AnyObject;
        // SAFETY: documented AppKit calls on a live window, on the main
        // thread; 0..3 are close, minimise and zoom.
        unsafe {
            let buttons = [0usize, 1, 2].map(|kind| -> *mut AnyObject { msg_send![win, standardWindowButton: kind] });
            if buttons.iter().any(|b| b.is_null()) {
                return;
            }
            let bar: *mut AnyObject = msg_send![buttons[0], superview];
            let holder: *mut AnyObject = if bar.is_null() { bar } else { msg_send![bar, superview] };
            if holder.is_null() {
                return;
            }
            let [first, second]: [NSRect; 2] = [msg_send![buttons[0], frame], msg_send![buttons[1], frame]];
            let gap = second.origin.x - first.origin.x;
            let window: NSRect = msg_send![win, frame];
            let mut area: NSRect = msg_send![holder, frame];
            area.size.height = first.size.height + at.y;
            area.origin.y = window.size.height - area.size.height;
            let _: () = msg_send![holder, setFrame: area];
            for (i, b) in buttons.into_iter().enumerate() {
                let _: () = msg_send![b, setHidden: !visible];
                let place = NSPoint::new(at.x + i as f64 * gap, first.origin.y);
                let _: () = msg_send![b, setFrameOrigin: place];
            }
        }
    }

    pub fn erase_store(_: &Path, store: [u8; 16]) {
        WebView::remove_data_store(&store, |r| {
            if let Err(e) = r {
                eprintln!("could not erase profile data: {e}");
            }
        });
    }

    pub fn show_in_folder(p: &Path) {
        let _ = command("/usr/bin/open").arg("-R").arg(p).spawn();
    }

    pub fn menu(send: impl Fn(String) + Send + Sync + 'static) -> Menu {
        let item = |id: &str, text: &str, key: &str| {
            let k: Option<Accelerator> = (!key.is_empty()).then(|| key.parse().expect("valid shortcut"));
            MenuItem::with_id(id, text, true, k)
        };
        let menu = Menu::new();
        let add = |title: &str, items: &[&dyn muda::IsMenuItem]| {
            let s = Submenu::with_items(title, true, items).expect("menu");
            menu.append(&s).expect("menu");
        };
        add(
            "Drift",
            &[
                &P::about(None, None),
                &P::separator(),
                &item("settings", "Settings…", "Cmd+,"),
                &P::separator(),
                &P::hide(None),
                &P::hide_others(None),
                &P::separator(),
                &item("quit", "Quit Drift", "Cmd+Q"),
            ],
        );
        add(
            "File",
            &[
                &item("new-tab", "New Tab", "Cmd+T"),
                &item("focus-url", "Open Location…", "Cmd+L"),
                &item("reopen", "Reopen Closed Tab", "Cmd+Shift+T"),
                &item("duplicate", "Duplicate Tab", ""),
                &P::separator(),
                &item("close-tab", "Close Tab", "Cmd+W"),
                &item("print", "Print…", "Cmd+P"),
            ],
        );
        add(
            "Edit",
            &[
                &P::undo(None),
                &P::redo(None),
                &P::separator(),
                &P::cut(None),
                &P::copy(None),
                &P::paste(None),
                &P::select_all(None),
                &P::separator(),
                &item("find", "Find in Page…", "Cmd+F"),
            ],
        );
        add(
            "View",
            &[
                &item("layout", "Move Tabs to Top or Side", ""),
                &item("compact", "Compact Mode", "Cmd+S"),
                &item("library", "Library", "Cmd+Y"),
                &item("downloads", "Downloads", "Cmd+J"),
                &item("boost", "Boost This Site…", "Cmd+B"),
                &item("zap", "Hide Elements on Page", "Cmd+Shift+H"),
                &item("copy-url", "Copy Page Address", "Cmd+Shift+C"),
                &P::separator(),
                &item("reload", "Reload", "Cmd+R"),
                &item("zoom-in", "Zoom In", "Cmd+="),
                &item("zoom-out", "Zoom Out", "Cmd+-"),
                &item("zoom-reset", "Actual Size", "Cmd+0"),
                &P::separator(),
                &item("mods", "Mods…", "Cmd+Shift+M"),
                &item("mods-off", "Turn Off All Mods", ""),
                &P::separator(),
                &item("engine", "Switch This Site's Engine", ""),
                &P::fullscreen(None),
            ],
        );
        add(
            "Develop",
            &[
                &item("devtools", "Inspect Page", "Cmd+Alt+I"),
                &P::separator(),
                &item("design", "Spacing and Layout Tools", "Cmd+Shift+D"),
                &item("design-check", "Check This Page's Layout", ""),
                &item("pick-color", "Pick a Color From the Screen", ""),
                &P::separator(),
                &item("width-390", "Phone Width (390)", ""),
                &item("width-768", "Tablet Width (768)", ""),
                &item("width-1024", "Small Laptop Width (1024)", ""),
                &item("width-0", "Full Width", ""),
            ],
        );
        add(
            "Tabs",
            &[
                &item("back", "Back", "Cmd+["),
                &item("forward", "Forward", "Cmd+]"),
                &P::separator(),
                &item("next-tab", "Next Tab", "Ctrl+Tab"),
                &item("prev-tab", "Previous Tab", "Ctrl+Shift+Tab"),
                &item("next-profile", "Next Profile", "Cmd+Alt+Right"),
                &item("prev-profile", "Previous Profile", "Cmd+Alt+Left"),
            ],
        );
        add("Window", &[&P::minimize(None), &P::maximize(None), &item("close-window", "Close Window", "Cmd+Shift+W")]);
        menu.init_for_nsapp();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| send(e.id().0.clone()))));
        menu
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use tao::platform::windows::WindowBuilderExtWindows;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        Graphics::Gdi::{CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_OR, SetWindowRgn},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::{HWND_BOTTOM, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos},
    };
    use wry::{MemoryUsageLevel, WebViewBuilderExtWindows, WebViewExtWindows};

    /// Page focus swallows keystrokes on Windows, so pages forward these few
    /// shortcuts. The names are checked again on arrival.
    pub const KEYS_JS: &str = r#"(() => {
      const raw = window.webkit?.messageHandlers?.ipc ?? window.chrome.webview;
      const post = raw.postMessage.bind(raw);
      const send = (s) => post("__TOKEN__" + s);
      addEventListener("keydown", (e) => {
        if (!e.isTrusted) return;
        const k = (e.ctrlKey ? "c" : "") + (e.shiftKey ? "s" : "") + (e.altKey ? "a" : "") + ":" + e.key.toLowerCase();
        const m = { "c:t": "new-tab", "c:l": "focus-url", "cs:t": "reopen", "c:w": "close-tab", "c:f": "find", "c:s": "compact",
          "c:j": "downloads", "c:y": "library", "c:b": "boost", "cs:d": "design", "cs:h": "zap", "cs:m": "mods", "csa:m": "mods-off", "cs:c": "copy-url", "c:,": "settings", "c:tab": "next-tab", "cs:tab": "prev-tab", "a:arrowleft": "back", "a:arrowright": "forward",
          "c:=": "zoom-in", "c:-": "zoom-out", "c:0": "zoom-reset" }[k];
        if (m) { e.preventDefault(); e.stopImmediatePropagation(); send(m); }
      }, true);
      addEventListener("fullscreenchange", () => send(document.fullscreenElement ? "fullscreen-on" : "fullscreen-off"), true);
    })()"#;
    pub fn window_options(b: WindowBuilder) -> WindowBuilder {
        b.with_decorations(false).with_undecorated_shadow(true)
    }

    fn store_name(store: [u8; 16]) -> String {
        store.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// All web views must be given the same switches to share one engine.
    /// Previous pages and spare processes are not kept in memory, pages of
    /// one site share a process, and blocked hosts never resolve.
    /// The last two features turned off are Chromium refusing uBlock Origin,
    /// which is an extension of the second generation.
    fn switches(block: bool) -> String {
        let mut s = String::from(
            "--disable-features=msWebOOUI,msPdfOOUI,BackForwardCache,SpareRendererForSitePerProcess,\
             ExtensionManifestV2Unsupported,ExtensionManifestV2Disabled --process-per-site",
        );
        if block {
            let rules: Vec<_> = crate::blocked_hosts().map(|h| format!("MAP {h} ~NOTFOUND,MAP *.{h} ~NOTFOUND")).collect();
            s += &format!(" --host-resolver-rules=\"{}\"", rules.join(","));
        }
        s
    }

    pub fn ui_options<'a>(b: WebViewBuilder<'a>, block: bool, _other: Option<&WebView>, _gone: impl Fn() + 'static) -> WebViewBuilder<'a> {
        b.with_additional_browser_args(switches(block)).with_browser_extensions_enabled(true).with_incognito(true)
    }

    pub fn tab_options<'a>(b: WebViewBuilder<'a>, store: [u8; 16], block: bool, _crashed: impl Fn() + 'static) -> WebViewBuilder<'a> {
        b.with_additional_browser_args(switches(block)).with_browser_extensions_enabled(true).with_profile_name(store_name(store))
    }

    /// Blocking is part of the engine's switches here, so it is always ready
    /// and a change applies the next time the app starts.
    pub fn prepare_blocker(_: impl Fn() + 'static) {}

    pub fn set_blocking(_: &WebView, _: bool) {}

    /// WebView2 has no way to save a tab's back and forward history.
    pub type Saved = ();

    pub fn save_history(_: &WebView) -> Option<Saved> {
        None
    }

    pub fn restore_history(_: &WebView, _: &Saved) -> bool {
        false
    }

    pub fn copy_command() -> std::process::Command {
        command("clip.exe")
    }

    pub fn round(v: &WebView, radius: f64, w: f64, h: f64, scale: f64) {
        let px = |n: f64| (n * scale).round() as i32;
        // SAFETY: the handle belongs to this live webview; the system takes
        // ownership of the region.
        unsafe {
            let rgn = CreateRoundRectRgn(0, 0, px(w) + 1, px(h) + 1, px(radius * 2.0), px(radius * 2.0));
            SetWindowRgn(v.hwnd().0 as _, rgn, 1);
        }
    }

    /// Pages have a color picker of their own here.
    pub fn pick_color(_: impl Fn(String) + 'static) {}

    /// Child windows can't fade; the page behind a preview is hidden instead.
    pub fn dim(_: &WebView, _: bool) {}

    pub fn background(v: &WebView, on: bool) {
        let _ = v.set_memory_usage_level(if on { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal });
    }

    pub fn window_buttons(_: &Window, _: bool, _: f64) {}

    /// Child windows hide what is below them, so only the given rectangles of
    /// the interface are kept while it is above the pages with a menu open.
    pub fn cut_out(v: &WebView, parts: Option<[[f64; 4]; 2]>, scale: f64) {
        let px = |n: f64| (n * scale).round() as i32;
        // SAFETY: the handle belongs to this live webview; the system takes
        // ownership of the region that is set, and the other one is freed.
        unsafe {
            let hwnd = v.hwnd().0 as _;
            let Some([a, b]) = parts else {
                SetWindowRgn(hwnd, std::ptr::null_mut(), 1);
                return;
            };
            let make = |[x, y, w, h]: [f64; 4]| CreateRectRgn(px(x), px(y), px(x + w), px(y + h));
            let (whole, menu) = (make(a), make(b));
            CombineRgn(whole, whole, menu, RGN_OR);
            DeleteObject(menu as _);
            SetWindowRgn(hwnd, whole, 1);
        }
    }

    /// Moves the interface above or below the pages.
    pub fn raise(v: &WebView, above: bool, _shadow: bool) {
        let place = if above { HWND_TOP } else { HWND_BOTTOM };
        // SAFETY: the handle belongs to this live webview.
        unsafe {
            SetWindowPos(v.hwnd().0 as _, place, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// The sidebar is moved step by step.
    pub const GLIDES: bool = false;

    pub fn glide(_: &WebView, _: &Window, _: f64, _: f64, _: f64) {}

    pub fn glide_end(_: &WebView, _: &Window) {}

    pub fn show_behind(w: &Window) {
        w.set_visible(true);
    }

    pub fn keep_drawing(_: &WebView) {}

    pub fn can_go_back(_: &WebView) -> bool {
        true
    }

    pub fn use_crypto_key(_: &WebView, _: [u8; 16]) {}

    /// The engine does not say which process a page runs in.
    /// Loading the interface again is enough here.
    pub fn end_page(_: &WebView) {}

    pub fn page_pid(_: &WebView) -> i32 {
        0
    }

    /// This process and every process below it, which is where the web engine
    /// runs.
    pub fn family<'a>(_: impl Iterator<Item = &'a WebView>) -> Vec<(i32, Kind)> {
        let me = std::process::id();
        let mut all = vec![];
        // SAFETY: plain system queries on handles opened and closed here.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return vec![(me as i32, Kind::App)];
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e);
            while more != 0 {
                all.push((e.th32ProcessID, e.th32ParentProcessID));
                more = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        let mut family = vec![me];
        let mut i = 0;
        while i < family.len() {
            let parent = family[i];
            let kids = all.iter().filter(|(id, p)| *p == parent && *id != 0).map(|k| k.0);
            let new: Vec<u32> = kids.filter(|k| !family.contains(k)).collect();
            family.extend(new);
            i += 1;
        }
        family.into_iter().map(|p| (p as i32, if p == me { Kind::App } else { Kind::Page })).collect()
    }

    /// A process's private memory.
    pub fn footprint(pid: i32) -> u64 {
        // SAFETY: plain system queries on a handle opened and closed here; the size passed matches the struct.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
            if h.is_null() {
                return 0;
            }
            let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            let ok = K32GetProcessMemoryInfo(h, (&raw mut m).cast(), size) != 0;
            CloseHandle(h);
            if ok { m.PrivateUsage as u64 } else { 0 }
        }
    }

    pub fn erase_store(data: &Path, store: [u8; 16]) {
        let dir = data.join("web").join("EBWebView").join(store_name(store));
        // The engine lets go of its files a moment after the tabs close.
        std::thread::spawn(move || {
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                    return;
                }
            }
            eprintln!("could not erase profile data in {}", dir.display());
        });
    }

    pub fn show_in_folder(p: &Path) {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(p);
        let _ = command("explorer.exe").arg(arg).spawn();
    }

    /// Windows has no menu bar here; shortcuts come from `KEYS_JS` instead.
    pub struct NoMenu;

    pub fn menu(_: impl Fn(String) + Send + Sync + 'static) -> NoMenu {
        NoMenu
    }
}

pub use os::*;

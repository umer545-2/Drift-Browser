//! Runs extensions through the Mac's own support for them: uBlock Origin
//! Lite, which comes with the app, and the ones a profile has added.
//!
//! Each profile has its own copies with their own settings. uBlock's filter
//! lists are compiled once and kept on disk by the system, which does the
//! blocking itself. Needs macOS 15.4 or newer.

use block2::{Block, RcBlock};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyClass, AnyObject, NSObject},
    sel,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSUUID};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map::Entry},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use wry::{WebView, WebViewExtMacOS};

/// WKWebExtensionContextPermissionStatusGrantedExplicitly.
const GRANTED: isize = 3;

/// The key of the extension that comes with the app.
pub const UBLOCK: &str = "ublock-lite";

/// An extension a profile has.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub key: String,
    pub path: PathBuf,
    pub on: bool,
    /// Its own pages, which only Windows needs to know.
    pub popup: String,
    pub options: String,
}

/// What extensions ask of the browser. Tickets are for the answer.
#[derive(Debug)]
pub enum Tell {
    Open {
        url: String,
        front: bool,
        ticket: u64,
    },
    Activate(u64),
    Close(u64),
    /// More access than it was given: which extension, and to what.
    Ask {
        key: String,
        what: Vec<String>,
        ticket: u64,
    },
    /// An extension came up or failed to.
    Changed,
}

type Store = [u8; 16];
type Teller = Box<dyn Fn(Store, Tell)>;
type Answer = Block<dyn Fn(*mut AnyObject)>;
type Answers = Block<dyn Fn(*mut AnyObject, *mut AnyObject)>;

/// Where the panel hangs: the interface, and the button's place in it.
type Spot = (Weak<AnyObject>, NSRect);

struct TabVars {
    /// Which of the browser's tabs this is.
    id: Arc<AtomicU64>,
    page: Weak<AnyObject>,
    window: Weak<Tabs>,
}

#[derive(Default)]
struct TabsVars {
    store: Store,
    list: RefCell<Vec<Retained<Tab>>>,
    active: RefCell<Option<Retained<Tab>>>,
    spot: RefCell<Option<Spot>>,
}

define_class!(
    // SAFETY: NSObject may be subclassed, and nothing here needs a Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DriftExtensionTab"]
    #[ivars = TabVars]
    /// A page, as extensions see it. WebKit asks the page itself for the rest.
    struct Tab;

    impl Tab {
        #[unsafe(method_id(windowForWebExtensionContext:))]
        fn window(&self, _: &AnyObject) -> Option<Retained<Tabs>> {
            self.ivars().window.load()
        }

        #[unsafe(method_id(webViewForWebExtensionContext:))]
        fn page(&self, _: &AnyObject) -> Option<Retained<AnyObject>> {
            self.ivars().page.load()
        }

        #[unsafe(method(activateForWebExtensionContext:completionHandler:))]
        fn activate(&self, _: &AnyObject, done: &Answer) {
            self.tell(Tell::Activate);
            done.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(closeForWebExtensionContext:completionHandler:))]
        fn close(&self, _: &AnyObject, done: &Answer) {
            self.tell(Tell::Close);
            done.call((std::ptr::null_mut(),));
        }
    }
);

impl Tab {
    fn tell(&self, what: fn(u64) -> Tell) {
        if let Some(w) = self.ivars().window.load() {
            tell(w.ivars().store, what(self.ivars().id.load(Ordering::Relaxed)));
        }
    }
}

define_class!(
    // SAFETY: as above.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DriftExtensionWindow"]
    #[ivars = TabsVars]
    /// A profile's window, which also answers what extensions ask of the app.
    struct Tabs;

    impl Tabs {
        #[unsafe(method_id(tabsForWebExtensionContext:))]
        fn tabs(&self, _: &AnyObject) -> Retained<NSArray<Tab>> {
            NSArray::from_retained_slice(&self.ivars().list.borrow())
        }

        #[unsafe(method_id(activeTabForWebExtensionContext:))]
        fn active(&self, _: &AnyObject) -> Option<Retained<Tab>> {
            self.ivars().active.borrow().clone()
        }

        #[unsafe(method_id(webExtensionController:openWindowsForExtensionContext:))]
        fn windows(&self, _: &AnyObject, _: &AnyObject) -> Retained<NSArray<Tabs>> {
            // SAFETY: `self` is a live object of this class.
            let me = unsafe { Retained::retain(std::ptr::from_ref(self).cast_mut()) };
            NSArray::from_retained_slice(me.as_slice())
        }

        #[unsafe(method_id(webExtensionController:focusedWindowForExtensionContext:))]
        fn focused(&self, _: &AnyObject, _: &AnyObject) -> Option<Retained<Tabs>> {
            // SAFETY: as above.
            unsafe { Retained::retain(std::ptr::from_ref(self).cast_mut()) }
        }

        #[unsafe(method(webExtensionController:openNewTabUsingConfiguration:forExtensionContext:completionHandler:))]
        fn open_tab(&self, _: &AnyObject, setup: &AnyObject, context: &AnyObject, done: &Answers) {
            // SAFETY: documented properties of the setup.
            unsafe {
                let url: Option<Retained<AnyObject>> = msg_send![setup, url];
                let front: bool = msg_send![setup, shouldBeActive];
                match url {
                    Some(url) => self.open(context, &url, front, Some(done)),
                    None => done.call((std::ptr::null_mut(), std::ptr::null_mut())),
                }
            }
        }

        #[unsafe(method(webExtensionController:openNewWindowUsingConfiguration:forExtensionContext:completionHandler:))]
        fn open_window(&self, _: &AnyObject, setup: &AnyObject, context: &AnyObject, done: &Answers) {
            // SAFETY: a documented property, an array of addresses.
            unsafe {
                let urls: Retained<AnyObject> = msg_send![setup, tabURLs];
                list(&urls).iter().for_each(|u| self.open(context, u, true, None));
            }
            done.call((std::ptr::null_mut(), std::ptr::null_mut()));
        }

        #[unsafe(method(webExtensionController:promptForPermissions:inTab:forExtensionContext:completionHandler:))]
        fn ask_more(&self, _: &AnyObject, what: &AnyObject, _: Option<&AnyObject>, context: &AnyObject, done: &Answers) {
            self.ask(what, context, done);
        }

        #[unsafe(method(webExtensionController:promptForPermissionToAccessURLs:inTab:forExtensionContext:completionHandler:))]
        fn ask_pages(&self, _: &AnyObject, what: &AnyObject, _: Option<&AnyObject>, context: &AnyObject, done: &Answers) {
            self.ask(what, context, done);
        }

        #[unsafe(method(webExtensionController:promptForPermissionMatchPatterns:inTab:forExtensionContext:completionHandler:))]
        fn ask_sites(&self, _: &AnyObject, what: &AnyObject, _: Option<&AnyObject>, context: &AnyObject, done: &Answers) {
            self.ask(what, context, done);
        }

        #[unsafe(method(webExtensionController:openOptionsPageForExtensionContext:completionHandler:))]
        fn options(&self, _: &AnyObject, context: &AnyObject, done: &Answer) {
            // SAFETY: a documented property.
            unsafe {
                let url: Option<Retained<AnyObject>> = msg_send![context, optionsPageURL];
                if let Some(url) = url {
                    self.open(context, &url, true, None);
                }
            }
            done.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(webExtensionController:presentPopupForAction:forExtensionContext:completionHandler:))]
        fn present(&self, _: &AnyObject, action: &AnyObject, _: &AnyObject, done: &Answer) {
            if let Some((view, at)) = self.ivars().spot.take()
                && let Some(view) = view.load()
            {
                // SAFETY: documented calls; the panel is ready to be shown.
                // 1 is the lower edge.
                unsafe {
                    let panel: Option<Retained<AnyObject>> = msg_send![action, popupPopover];
                    // A panel would come up in front of everything, so tests
                    // draw it inside the hidden window.
                    #[cfg(debug_assertions)]
                    if QUIET.get() {
                        let page: Option<Retained<AnyObject>> = msg_send![action, popupWebView];
                        if let Some(page) = page {
                            let _: () = msg_send![&page, _setWindowOcclusionDetectionEnabled: false];
                            let _: () = msg_send![&*view, addSubview: &*page];
                            let _: () = msg_send![&page, setFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 600.0))];
                        }
                        done.call((std::ptr::null_mut(),));
                        return;
                    }
                    if let Some(panel) = panel {
                        let _: () = msg_send![&panel, showRelativeToRect: at, ofView: &*view, preferredEdge: 1usize];
                    }
                }
            }
            done.call((std::ptr::null_mut(),));
        }
    }
);

impl Tabs {
    fn new(mtm: MainThreadMarker, store: Store) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TabsVars { store, ..TabsVars::default() });
        // SAFETY: the plain NSObject constructor.
        unsafe { msg_send![super(this), init] }
    }

    /// Opens an address: web pages in the browser, which answers later with
    /// the tab, and the extension's own pages in a small window.
    ///
    /// `context` and `url` must be a WKWebExtensionContext and an NSURL.
    unsafe fn open(&self, context: &AnyObject, url: &AnyObject, front: bool, done: Option<&Answers>) {
        let address = unsafe {
            let a: Retained<NSString> = msg_send![url, absoluteString];
            a.to_string()
        };
        if address.starts_with("https://") || address.starts_with("http://") {
            let ticket = done.map_or(0, |d| ticket(Ticket::Tab(d.copy())));
            return tell(self.ivars().store, Tell::Open { url: address, front, ticket });
        }
        if [OURS, SAFARI].iter().any(|s| address.starts_with(&format!("{s}://"))) {
            unsafe { own_window(context, url) };
        }
        done.iter().for_each(|d| d.call((std::ptr::null_mut(), std::ptr::null_mut())));
    }

    /// Passes a request for more access on to the person. `what` is a set of
    /// names, addresses or patterns.
    fn ask(&self, what: &AnyObject, context: &AnyObject, done: &Answers) {
        // SAFETY: documented properties; every object can describe itself.
        let (key, words) = unsafe {
            let key: Retained<NSString> = msg_send![context, uniqueIdentifier];
            let what = all(what);
            let words = what.iter().map(|o| {
                let s: Retained<NSString> =
                    if msg_send![&**o, respondsToSelector: sel!(string)] { msg_send![&**o, string] } else { msg_send![&**o, description] };
                s.to_string()
            });
            (key.to_string(), words.collect())
        };
        let what = what.retain();
        tell(self.ivars().store, Tell::Ask { key, what: words, ticket: ticket(Ticket::Ask(done.copy(), what)) });
    }
}

/// An answer WebKit is waiting for.
enum Ticket {
    Tab(RcBlock<dyn Fn(*mut AnyObject, *mut AnyObject)>),
    Ask(RcBlock<dyn Fn(*mut AnyObject, *mut AnyObject)>, Retained<AnyObject>),
}

fn ticket(t: Ticket) -> u64 {
    let n = LAST.get() + 1;
    LAST.set(n);
    TICKETS.with_borrow_mut(|all| all.insert(n, t));
    n
}

fn tell(store: Store, what: Tell) {
    TELL.with_borrow(|t| {
        if let Some(t) = t {
            t(store, what)
        }
    });
}

/// Shows one of an extension's own pages in a small window.
///
/// `context` and `url` must be a WKWebExtensionContext and an NSURL.
unsafe fn own_window(context: &AnyObject, url: &AnyObject) {
    unsafe {
        let config: Option<Retained<AnyObject>> = msg_send![context, webViewConfiguration];
        let Some(config) = config else { return };
        let size = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(860.0, 680.0));
        let new = |class: &std::ffi::CStr| -> *mut AnyObject { msg_send![AnyClass::get(class).expect("AppKit"), alloc] };
        let view: *mut AnyObject = msg_send![new(c"WKWebView"), initWithFrame: size, configuration: &*config];
        let Some(view) = Retained::from_raw(view) else { return };
        let ask: Retained<AnyObject> = msg_send![AnyClass::get(c"NSURLRequest").expect("Foundation"), requestWithURL: url];
        let _: *mut AnyObject = msg_send![&view, loadRequest: &*ask];
        // Titled, closable, resizable. It frees itself when it is closed.
        let window: *mut AnyObject =
            msg_send![new(c"NSWindow"), initWithContentRect: size, styleMask: 11usize, backing: 2usize, defer: false];
        let extension: Retained<AnyObject> = msg_send![context, webExtension];
        let name: Option<Retained<NSString>> = msg_send![&extension, displayName];
        let _: () = msg_send![window, setTitle: &*name.unwrap_or_else(|| text("Extension"))];
        let _: () = msg_send![window, setContentView: &*view];
        let _: () = msg_send![window, center];
        if !QUIET.get() {
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![window, makeKeyAndOrderFront: none];
        }
    }
}

/// Reading an extension's files takes a moment.
enum Read {
    Busy,
    Done(Retained<AnyObject>),
    Failed(String),
}

struct Loaded {
    controller: Retained<AnyObject>,
    tabs: Retained<Tabs>,
    /// The extensions that are running, by key.
    live: HashMap<String, Retained<AnyObject>>,
}

thread_local! {
    static PROFILES: RefCell<HashMap<Store, Loaded>> = RefCell::new(HashMap::new());
    static WANTED: RefCell<HashMap<Store, Vec<Want>>> = RefCell::new(HashMap::new());
    static FILES: RefCell<HashMap<PathBuf, Read>> = RefCell::new(HashMap::new());
    /// What went wrong when an extension was started.
    static TROUBLE: RefCell<HashMap<(Store, String), String>> = RefCell::new(HashMap::new());
    static TICKETS: RefCell<HashMap<u64, Ticket>> = RefCell::new(HashMap::new());
    static LAST: Cell<u64> = const { Cell::new(0) };
    static TELL: RefCell<Option<Teller>> = const { RefCell::new(None) };
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// The start of the address of an extension's own pages.
const OURS: &str = "webkit-extension";
/// The same in Safari. uBlock Origin Lite looks at it to tell which engine it
/// runs in. Without it, it adds rules at every start that this engine does not
/// support, and all of its lists are then prepared again each time.
const SAFARI: &str = "safari-web-extension";

/// uBlock Origin Lite: the official files, unchanged, beside the app's icon or
/// beside the program. Unpacked, so that nothing is unpacked at every start.
pub fn ublock() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let here = exe.parent()?;
    [here.parent()?.join("Resources"), here.to_path_buf()].into_iter().flat_map(|d| [d.join("ublock-lite"), d.join("ublock-lite.zip")]).find(|f| f.exists())
}

fn text(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

/// `teller` hears what extensions ask of the browser.
pub fn prepare(quiet: bool, teller: impl Fn(Store, Tell) + 'static) {
    QUIET.set(quiet);
    TELL.set(Some(Box::new(teller)));
    if let Some(class) = AnyClass::get(c"WKWebExtensionMatchPattern") {
        // SAFETY: a documented call, once, before any extension is read.
        unsafe {
            let _: () = msg_send![class, registerCustomURLScheme: &*text(SAFARI)];
        }
    }
}

/// Reads an extension's files, then starts it wherever it is wanted.
fn read_files(path: PathBuf) {
    let Some(class) = AnyClass::get(c"WKWebExtension") else { return };
    FILES.with_borrow_mut(|f| f.insert(path.clone(), Read::Busy));
    let at = text(&path.to_string_lossy());
    let done = RcBlock::new(move |found: *mut AnyObject, error: *mut AnyObject| {
        // SAFETY: WebKit hands over a valid extension or an error, on the
        // main thread.
        let read = unsafe { Retained::retain(found).map_or_else(|| Read::Failed(reason(error)), Read::Done) };
        if let Read::Failed(why) = &read {
            eprintln!("could not read the extension in {}: {why}", path.display());
        }
        FILES.with_borrow_mut(|f| f.insert(path.clone(), read));
        sync_all();
    });
    // SAFETY: documented calls, available where the class exists.
    unsafe {
        let url: Retained<AnyObject> = msg_send![AnyClass::get(c"NSURL").expect("Foundation"), fileURLWithPath: &*at];
        let _: () = msg_send![class, extensionWithResourceBaseURL: &*url, completionHandler: &*done];
    }
}

fn sync_all() {
    let stores: Vec<Store> = PROFILES.with_borrow(|p| p.keys().copied().collect());
    stores.into_iter().for_each(sync);
}

/// Starts and stops a profile's extensions to match what is wanted.
fn sync(store: Store) {
    let wanted: Vec<Want> = WANTED.with_borrow(|w| w.get(&store).into_iter().flatten().filter(|w| w.on).cloned().collect());
    let mut unread = vec![];
    PROFILES.with_borrow_mut(|p| {
        let Some(l) = p.get_mut(&store) else { return };
        let stop: Vec<String> = l.live.keys().filter(|k| !wanted.iter().any(|w| w.key == **k)).cloned().collect();
        stop.iter().for_each(|k| l.stop(k));
        for w in &wanted {
            let known = TROUBLE.with_borrow(|t| t.contains_key(&(store, w.key.clone())));
            if known || l.live.contains_key(&w.key) {
                continue;
            }
            let ready = FILES.with_borrow(|f| match f.get(&w.path) {
                Some(Read::Done(e)) => Some(Ok(e.clone())),
                Some(Read::Failed(why)) => Some(Err(why.clone())),
                Some(Read::Busy) => None,
                None => {
                    unread.push(w.path.clone());
                    None
                }
            });
            let Some(ready) = ready else { continue };
            if let Err(why) = ready.and_then(|e| l.start(store, &w.key, &e)) {
                eprintln!("the extension {} did not start: {why}", w.key);
                TROUBLE.with_borrow_mut(|t| t.insert((store, w.key.clone()), why));
            }
            tell(store, Tell::Changed);
        }
    });
    unread.into_iter().for_each(read_files);
}

/// `error` must be null or a valid NSError.
unsafe fn reason(error: *mut AnyObject) -> String {
    if error.is_null() {
        return "no reason given".into();
    }
    let said: Retained<NSString> = unsafe { msg_send![error, localizedDescription] };
    said.to_string()
}

impl Loaded {
    fn new(store: Store, data: &AnyObject) -> Option<Self> {
        let (config, class) = (AnyClass::get(c"WKWebExtensionControllerConfiguration")?, AnyClass::get(c"WKWebExtensionController")?);
        // SAFETY: documented constructors.
        unsafe {
            let c: Retained<AnyObject> = msg_send![config, configurationWithIdentifier: &*NSUUID::from_bytes(store)];
            let _: () = msg_send![&c, setDefaultWebsiteDataStore: data];
            let raw: *mut AnyObject = msg_send![class, alloc];
            let raw: *mut AnyObject = msg_send![raw, initWithConfiguration: &*c];
            let (controller, tabs) = (Retained::from_raw(raw)?, Tabs::new(MainThreadMarker::new()?, store));
            let _: () = msg_send![&controller, setDelegate: &*tabs];
            let _: () = msg_send![&controller, didOpenWindow: &*tabs];
            let _: () = msg_send![&controller, didFocusWindow: &*tabs];
            Some(Self { controller, tabs, live: HashMap::new() })
        }
    }

    /// The tab of a page, new if need be. Forgets pages that are gone.
    fn tab(&self, page: &AnyObject, id: Option<&Arc<AtomicU64>>) -> Option<Retained<Tab>> {
        let vars = self.tabs.ivars();
        let (gone, kept): (Vec<_>, Vec<_>) = vars.list.take().into_iter().partition(|t| t.ivars().page.load().is_none());
        let old = kept.iter().find(|t| t.ivars().page.load().is_some_and(|p| std::ptr::eq(&*p, page))).cloned();
        *vars.list.borrow_mut() = kept;
        if vars.active.borrow().as_ref().is_some_and(|a| gone.iter().any(|t| Retained::as_ptr(t) == Retained::as_ptr(a))) {
            vars.active.take();
        }
        // SAFETY: documented calls with tabs of this window. Nothing is
        // borrowed while WebKit asks for the tabs in return.
        unsafe {
            for t in &gone {
                let _: () = msg_send![&self.controller, didCloseTab: &**t, windowIsClosing: false];
            }
            if old.is_some() {
                return old;
            }
            let vars_of = TabVars { id: id?.clone(), page: Weak::new(page), window: Weak::from_retained(&self.tabs) };
            let new = Tab::alloc(MainThreadMarker::new()?).set_ivars(vars_of);
            let new: Retained<Tab> = msg_send![super(new), init];
            vars.list.borrow_mut().push(new.clone());
            let _: () = msg_send![&self.controller, didOpenTab: &*new];
            Some(new)
        }
    }

    fn stop(&mut self, key: &str) {
        let Some(c) = self.live.remove(key) else { return };
        let mut error: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: a documented call with a context that was loaded here.
        let _: bool = unsafe { msg_send![&self.controller, unloadExtensionContext: &*c, error: &mut error] };
    }

    /// Starts an extension with everything its manifest asks for, which the
    /// person agreed to when adding it.
    fn start(&mut self, store: Store, key: &str, extension: &AnyObject) -> Result<(), String> {
        // SAFETY: documented calls with values from the extension itself.
        unsafe {
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let class = AnyClass::get(c"WKWebExtensionContext").ok_or("This needs macOS 15.4 or newer.")?;
            let c: Retained<AnyObject> = msg_send![class, contextForExtension: extension];
            // Its saved settings are found again by these.
            let _: () = msg_send![&c, setUniqueIdentifier: &*text(key)];
            let place: Store = match key {
                UBLOCK => store,
                _ => Sha256::digest([&store[..], key.as_bytes()].concat())[..16].try_into().expect("16 bytes"),
            };
            let scheme = if key == UBLOCK { SAFARI } else { OURS };
            let address = format!("{scheme}://{}/", NSUUID::from_bytes(place));
            let address: Retained<AnyObject> = msg_send![AnyClass::get(c"NSURL").expect("Foundation"), URLWithString: &*text(&address)];
            let _: () = msg_send![&c, setBaseURL: &*address];
            let _: () = msg_send![&c, setInspectable: true];
            let asks: Retained<AnyObject> = msg_send![extension, requestedPermissions];
            for p in all(&asks) {
                let _: () = msg_send![&c, setPermissionStatus: GRANTED, forPermission: &*p];
            }
            let sites: Retained<AnyObject> = msg_send![extension, allRequestedMatchPatterns];
            for p in all(&sites) {
                let _: () = msg_send![&c, setPermissionStatus: GRANTED, forMatchPattern: &*p];
            }
            let ok: bool = msg_send![&self.controller, loadExtensionContext: &*c, error: &mut error];
            if !ok {
                return Err(reason(error));
            }
            self.live.insert(key.into(), c);
            Ok(())
        }
    }
}

/// `set` must be an NSSet.
unsafe fn all(set: &AnyObject) -> Vec<Retained<AnyObject>> {
    unsafe {
        let objects: Retained<AnyObject> = msg_send![set, allObjects];
        list(&objects)
    }
}

/// `array` must be an NSArray.
unsafe fn list(array: &AnyObject) -> Vec<Retained<AnyObject>> {
    unsafe {
        let n: usize = msg_send![array, count];
        (0..n).map(|i| msg_send![array, objectAtIndex: i]).collect()
    }
}

/// Puts the profile's extensions into the setup of a new page.
pub fn attach(config: &AnyObject, store: Store, data: &AnyObject) {
    let controller = PROFILES.with_borrow_mut(|p| match p.entry(store) {
        Entry::Occupied(l) => Some(l.get().controller.clone()),
        Entry::Vacant(v) => Some(v.insert(Loaded::new(store, data)?).controller.clone()),
    });
    let Some(controller) = controller else { return };
    sync(store);
    // SAFETY: a documented property, there wherever controllers are.
    unsafe {
        let _: () = msg_send![config, setWebExtensionController: &*controller];
    }
}

/// Sets which extensions a profile has.
pub fn want(store: Store, list: Vec<Want>) {
    TROUBLE.with_borrow_mut(|t| t.retain(|(s, k), _| *s != store || list.iter().any(|w| w.on && w.key == *k)));
    WANTED.with_borrow_mut(|w| w.insert(store, list));
    sync(store);
}

/// The files of an extension are about to change or go.
pub fn let_go(store: Store, key: &str) {
    let path = WANTED.with_borrow_mut(|w| {
        let list = w.get_mut(&store)?;
        let i = list.iter().position(|w| w.key == key)?;
        Some(list.remove(i).path)
    });
    PROFILES.with_borrow_mut(|p| p.get_mut(&store).into_iter().for_each(|l| l.stop(key)));
    TROUBLE.with_borrow_mut(|t| t.remove(&(store, key.to_string())));
    path.into_iter().for_each(|p| drop(FILES.with_borrow_mut(|f| f.remove(&p))));
}

/// Erases what an extension has saved.
pub fn erase(store: Store, key: &str) {
    let Some(controller) = PROFILES.with_borrow(|p| p.get(&store).map(|l| l.controller.clone())) else { return };
    let (Some(class), key) = (AnyClass::get(c"WKWebExtensionController"), key.to_string()) else { return };
    // SAFETY: documented calls. The list holds a record per extension that
    // has saved something, running or not.
    unsafe {
        let kinds: Retained<AnyObject> = msg_send![class, allExtensionDataTypes];
        let (of, home) = (kinds.clone(), controller.clone());
        let found = RcBlock::new(move |records: *mut AnyObject| {
            let Some(records) = records.as_ref() else { return };
            let ours: Vec<Retained<AnyObject>> = list(records)
                .into_iter()
                .filter(|r| {
                    let id: Retained<NSString> = msg_send![&**r, uniqueIdentifier];
                    id.to_string() == key
                })
                .collect();
            let done = RcBlock::new(|| {});
            let _: () = msg_send![&home, removeDataOfTypes: &*of, fromDataRecords: &*NSArray::from_retained_slice(&ours), completionHandler: &*done];
        });
        let _: () = msg_send![&controller, fetchDataRecordsOfTypes: &*kinds, completionHandler: &*found];
    }
}

/// Why an extension is not running, if it should be.
pub fn trouble(store: Store, key: &str) -> Option<String> {
    TROUBLE.with_borrow(|t| t.get(&(store, key.to_string())).cloned())
}

/// Tells extensions about a page as soon as it exists.
pub fn page(store: Store, id: &Arc<AtomicU64>, view: &WebView) {
    PROFILES.with_borrow(|p| p.get(&store).map(|l| l.tab(&view.webview(), Some(id))));
}

/// Tells extensions which page is in front.
pub fn front(store: Store, view: &WebView) {
    let found = PROFILES.with_borrow(|p| {
        let l = p.get(&store)?;
        Some((l.controller.clone(), l.tabs.clone(), l.tab(&view.webview(), None)?))
    });
    let Some((controller, tabs, tab)) = found else { return };
    let before = tabs.ivars().active.replace(Some(tab.clone()));
    if before.as_ref().is_some_and(|b| Retained::as_ptr(b) == Retained::as_ptr(&tab)) {
        return;
    }
    // SAFETY: a documented call with tabs of this window.
    let _: () = unsafe { msg_send![&controller, didActivateTab: &*tab, previousActiveTab: before.as_deref()] };
}

/// Clicks an extension's button for a page. Its panel opens below `rect` in
/// the interface.
pub fn click(store: Store, key: &str, view: &WebView, ui: &WebView, [x, y, w, h]: [f64; 4]) {
    front(store, view);
    let found = PROFILES.with_borrow(|p| {
        let l = p.get(&store)?;
        Some((l.live.get(key)?.clone(), l.tabs.clone(), l.tab(&view.webview(), None)?))
    });
    let Some((context, tabs, tab)) = found else { return };
    if !QUIET.get() || cfg!(debug_assertions) {
        let at = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        tabs.ivars().spot.replace(Some((Weak::new(&ui.webview()), at)));
    }
    // SAFETY: a documented call with a tab of this window.
    let _: () = unsafe { msg_send![&context, performActionForTab: &*tab] };
}

/// Opens an extension's settings page.
pub fn options(store: Store, key: &str) {
    let context = PROFILES.with_borrow(|p| p.get(&store)?.live.get(key).cloned());
    // SAFETY: documented properties.
    unsafe {
        if let Some(c) = context {
            let url: Option<Retained<AnyObject>> = msg_send![&c, optionsPageURL];
            url.iter().for_each(|u| own_window(&c, u));
        }
    }
}

/// Tells an extension which tab it got, if it is one that extensions can see.
pub fn opened(store: Store, ticket: u64, id: Option<u64>) {
    let Some(Ticket::Tab(done)) = TICKETS.with_borrow_mut(|t| t.remove(&ticket)) else { return };
    let tab = PROFILES.with_borrow(|p| {
        let list = p.get(&store)?.tabs.ivars().list.borrow();
        list.iter().find(|t| Some(t.ivars().id.load(Ordering::Relaxed)) == id).cloned()
    });
    let tab = tab.as_ref().map_or(std::ptr::null_mut(), |t| Retained::as_ptr(t).cast_mut().cast());
    done.call((tab, std::ptr::null_mut()));
}

/// The person's answer to a request for more access.
pub fn answer(ticket: u64, yes: bool) {
    let Some(Ticket::Ask(done, what)) = TICKETS.with_borrow_mut(|t| t.remove(&ticket)) else { return };
    // SAFETY: an empty set of the same kind means no.
    let none: Retained<AnyObject> = unsafe { msg_send![AnyClass::get(c"NSSet").expect("Foundation"), set] };
    let given = if yes { &what } else { &none };
    done.call((Retained::as_ptr(given).cast_mut(), std::ptr::null_mut()));
}

/// Lets go of a profile that is being deleted.
pub fn forget(store: Store) {
    let keys: Vec<String> = WANTED.with_borrow_mut(|w| w.remove(&store)).into_iter().flatten().map(|w| w.key).collect();
    keys.iter().for_each(|k| erase(store, k));
    sync(store);
    PROFILES.with_borrow_mut(|p| p.remove(&store));
}

/// What the extension has to say about itself, for tests.
#[cfg(debug_assertions)]
pub fn ask_panel(key: &str, js: &str) {
    let action = PROFILES.with_borrow(|p| {
        let l = p.values().find(|l| l.live.contains_key(key))?;
        let (c, t) = (l.live.get(key)?.clone(), l.tabs.ivars().active.borrow().clone());
        // SAFETY: documented calls.
        let a: Option<Retained<AnyObject>> = unsafe { msg_send![&c, actionForTab: t.as_deref()] };
        a
    });
    let Some(action) = action else { return println!("panel none") };
    // SAFETY: documented calls; the panel's page exists once it was opened.
    unsafe {
        let view: Option<Retained<AnyObject>> = msg_send![&action, popupWebView];
        let Some(view) = view else { return println!("panel closed") };
        if let Some(path) = js.strip_prefix("shot ") {
            let path = path.to_string();
            let done = RcBlock::new(move |image: *mut AnyObject, _: *mut AnyObject| {
                if !image.is_null() {
                    let data: Option<Retained<AnyObject>> = msg_send![image, TIFFRepresentation];
                    if let Some(data) = data {
                        let _: bool = msg_send![&data, writeToFile: &*text(&path), atomically: true];
                    }
                }
                println!("panel saved {}", !image.is_null());
            });
            let none: *const AnyObject = std::ptr::null();
            let _: () = msg_send![&view, takeSnapshotWithConfiguration: none, completionHandler: &*done];
            return;
        }
        let done = RcBlock::new(|v: *mut AnyObject, e: *mut AnyObject| {
            if v.is_null() {
                return println!("panel error {}", reason(e));
            }
            let said: Retained<NSString> = msg_send![v, description];
            println!("panel {said}");
        });
        let _: () = msg_send![&view, evaluateJavaScript: &*text(js), completionHandler: &*done];
    }
}

#[cfg(debug_assertions)]
pub fn report() -> String {
    PROFILES.with_borrow(|p| {
        let each = p.values().flat_map(|l| l.live.iter()).map(|(key, c)| {
            // SAFETY: documented properties.
            unsafe {
                let rules: bool = msg_send![c, hasContentModificationRules];
                let errors: Retained<AnyObject> = msg_send![c, errors];
                let said: Vec<String> = list(&errors).iter().take(6).map(|e| reason(Retained::as_ptr(e).cast_mut())).collect();
                format!("{key} on rules={rules} errors={} {said:?}", said.len())
            }
        });
        let mut all: Vec<String> = each.collect();
        all.sort();
        if all.is_empty() { "off".into() } else { all.join("; ") }
    })
}

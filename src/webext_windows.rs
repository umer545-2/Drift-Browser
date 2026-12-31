//! Runs extensions through WebView2: uBlock Origin, which comes with the app,
//! and the ones a profile has added.
//!
//! The engine keeps an added extension with the profile, by its folder.
//! Adding the same folder again is how it learns about a new version.
//! WebView2 shows no extension buttons, so their own pages open as tabs.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2_13, ICoreWebView2BrowserExtension, ICoreWebView2Profile7},
    ProfileAddBrowserExtensionCompletedHandler, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

pub const UBLOCK: &str = "ublock";

#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub key: String,
    pub path: PathBuf,
    pub on: bool,
    pub popup: String,
    pub options: String,
}

/// What extensions ask of the browser. WebView2 does the rest by itself.
#[derive(Debug)]
pub enum Tell {
    Open { url: String, front: bool, ticket: u64 },
    Changed,
}

type Store = [u8; 16];
type Teller = Box<dyn Fn(Store, Tell)>;

thread_local! {
    static PROFILES: RefCell<HashMap<Store, ICoreWebView2Profile7>> = RefCell::new(HashMap::new());
    static WANTED: RefCell<HashMap<Store, Vec<Want>>> = RefCell::new(HashMap::new());
    static ADDED: RefCell<HashMap<(Store, String), ICoreWebView2BrowserExtension>> = RefCell::new(HashMap::new());
    static BUSY: RefCell<HashSet<(Store, String)>> = RefCell::new(HashSet::new());
    static TROUBLE: RefCell<HashMap<(Store, String), String>> = RefCell::new(HashMap::new());
    static TELL: RefCell<Option<Teller>> = const { RefCell::new(None) };
}

/// uBlock Origin: the official files, unchanged, beside the program. If the
/// engine turns it down, the short built-in list still blocks.
pub fn ublock() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("extensions").join("ublock");
    dir.join("manifest.json").is_file().then_some(dir)
}

pub fn prepare(_quiet: bool, teller: impl Fn(Store, Tell) + 'static) {
    TELL.set(Some(Box::new(teller)));
}

fn tell(store: Store, what: Tell) {
    TELL.with_borrow(|t| {
        if let Some(t) = t {
            t(store, what)
        }
    });
}

/// Switches an extension on or off to match what is wanted.
fn switch(at: &(Store, String)) {
    let on = WANTED.with_borrow(|w| w.get(&at.0).into_iter().flatten().any(|w| w.key == at.1 && w.on));
    if let Some(e) = ADDED.with_borrow(|a| a.get(at).cloned()) {
        let done = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
        // SAFETY: a documented call on a live object, on the main thread.
        let _ = unsafe { e.Enable(on, &done) };
    }
}

fn sync(store: Store) {
    let Some(profile) = PROFILES.with_borrow(|p| p.get(&store).cloned()) else { return };
    let wanted: Vec<Want> = WANTED.with_borrow(|w| w.get(&store).cloned()).unwrap_or_default();
    for w in wanted {
        let at = (store, w.key.clone());
        if ADDED.with_borrow(|a| a.contains_key(&at)) {
            switch(&at);
            continue;
        }
        let failed = TROUBLE.with_borrow(|t| t.contains_key(&at));
        if failed || !BUSY.with_borrow_mut(|b| b.insert(at.clone())) {
            continue;
        }
        let from = at.clone();
        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, extension| {
            BUSY.with_borrow_mut(|b| b.remove(&from));
            match (result, extension) {
                (Ok(()), Some(e)) => {
                    ADDED.with_borrow_mut(|a| a.insert(from.clone(), e));
                    switch(&from);
                }
                (r, _) => {
                    let why = r.err().map_or_else(|| "The engine turned it down.".into(), |e| e.message());
                    eprintln!("the extension {} did not start: {why}", from.1);
                    TROUBLE.with_borrow_mut(|t| t.insert(from.clone(), why));
                }
            }
            tell(from.0, Tell::Changed);
            Ok(())
        }));
        // SAFETY: a documented call on a live profile, on the main thread.
        if let Err(e) = unsafe { profile.AddBrowserExtension(&HSTRING::from(w.path.as_path()), &done) } {
            BUSY.with_borrow_mut(|b| b.remove(&at));
            TROUBLE.with_borrow_mut(|t| t.insert(at, e.message()));
        }
    }
}

pub fn want(store: Store, list: Vec<Want>) {
    WANTED.with_borrow_mut(|w| w.insert(store, list));
    sync(store);
}

/// The files of an extension are about to change or go.
pub fn let_go(store: Store, key: &str) {
    let at = (store, key.to_string());
    WANTED.with_borrow_mut(|w| w.get_mut(&store).into_iter().for_each(|l| l.retain(|w| w.key != key)));
    ADDED.with_borrow_mut(|a| a.remove(&at));
    TROUBLE.with_borrow_mut(|t| t.remove(&at));
}

/// Removes an extension from the engine, with what it has saved.
pub fn erase(store: Store, key: &str) {
    if let Some(e) = ADDED.with_borrow_mut(|a| a.remove(&(store, key.to_string()))) {
        let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
        // SAFETY: a documented call on a live object, on the main thread.
        let _ = unsafe { e.Remove(&done) };
    }
}

pub fn trouble(store: Store, key: &str) -> Option<String> {
    TROUBLE.with_borrow(|t| t.get(&(store, key.to_string())).cloned())
}

/// The first page of a profile gives access to its extensions.
pub fn page(store: Store, _: &Arc<AtomicU64>, view: &WebView) {
    // SAFETY: documented calls on a live view. Older engines lack them.
    let profile = unsafe {
        view.controller()
            .CoreWebView2()
            .and_then(|w| w.cast::<ICoreWebView2_13>())
            .and_then(|w| w.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile7>())
    };
    match profile {
        Ok(p) => {
            let new = PROFILES.with_borrow_mut(|all| all.insert(store, p)).is_none();
            if new {
                sync(store);
            }
        }
        Err(e) => eprintln!("this WebView2 cannot run extensions: {e}"),
    }
}

pub fn front(_: Store, _: &WebView) {}

/// Opens one of an extension's own pages as a tab.
fn open(store: Store, key: &str, page: impl Fn(&Want) -> &str) {
    let path = WANTED.with_borrow(|w| w.get(&store)?.iter().find(|w| w.key == key).map(|w| page(w).to_string()));
    let extension = ADDED.with_borrow(|a| a.get(&(store, key.to_string())).cloned());
    if let (Some(path), Some(e)) = (path.filter(|p| !p.is_empty()), extension) {
        let mut id = PWSTR::null();
        // SAFETY: a documented call; the text is freed by `take_pwstr`.
        if unsafe { e.Id(&mut id) }.is_ok() {
            tell(store, Tell::Open { url: format!("chrome-extension://{}/{path}", take_pwstr(id)), front: true, ticket: 0 });
        }
    }
}

pub fn click(store: Store, key: &str, _: &WebView, _: &WebView, _: [f64; 4]) {
    open(store, key, |w| if w.popup.is_empty() { &w.options } else { &w.popup });
}

pub fn options(store: Store, key: &str) {
    open(store, key, |w| &w.options);
}

pub fn opened(_: Store, _: u64, _: Option<u64>) {}

pub fn answer(_: u64, _: bool) {}

pub fn forget(store: Store) {
    PROFILES.with_borrow_mut(|p| p.remove(&store));
    WANTED.with_borrow_mut(|w| w.remove(&store));
    ADDED.with_borrow_mut(|a| a.retain(|(s, _), _| *s != store));
}

//! What the browser remembers: profiles, tabs, history, bookmarks, settings.
//! No windowing code lives here, so all of it can be unit tested.

use crate::{boost::Boost, extensions::Installed, servo};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::{Host, Url};

const HISTORY_LIMIT: usize = 3000;
const CLOSED_LIMIT: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tab {
    pub id: u64,
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    /// The page a pinned tab goes back to when reset.
    #[serde(default)]
    pub home: Option<String>,
    /// A name chosen by the person, shown instead of the title.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub folder: Option<u64>,
    /// Scroll offset to restore after the tab wakes.
    #[serde(default)]
    pub scroll: f64,
    #[serde(skip)]
    pub last_active: Option<Instant>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    pub open: bool,
    /// A color like "#4a7dc9", or empty for none.
    #[serde(default)]
    pub color: String,
}

/// New tabs for this site always open in this profile.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    pub host: String,
    pub profile: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Visit {
    pub url: String,
    pub title: String,
    pub count: u32,
    pub last: u64,
}

/// How a site did in Servo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Site {
    /// The Servo release that was tried. A newer one gets to try again.
    pub servo: String,
    /// What went wrong, if anything did.
    #[serde(default)]
    pub bad: Option<String>,
    /// Picked by the person, so it stays whatever Servo learns.
    #[serde(default)]
    pub chosen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    System,
    Servo,
    /// Servo, but nobody knows yet whether it can show this site.
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: u64,
    pub name: String,
    pub color: String,
    /// Names this profile's own cookie and storage area in the web engine.
    pub store: [u8; 16],
    /// Protects encryption keys that sites save in this profile (macOS).
    #[serde(default = "random_bytes")]
    pub crypto_key: [u8; 16],
    /// Whether an outside controller may see and drive this profile.
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub tabs: Vec<Tab>,
    #[serde(default)]
    pub active: Option<u64>,
    #[serde(default)]
    pub split: Option<u64>,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub bookmarks: Vec<Link>,
    #[serde(default)]
    pub history: Vec<Visit>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub boosts: Vec<Boost>,
    /// How sites did in Servo, by host.
    #[serde(default)]
    pub sites: HashMap<String, Site>,
    #[serde(default)]
    pub extensions: Vec<Installed>,
    /// The mods this profile has on, by folder name.
    #[serde(default)]
    pub mods: Vec<String>,
    #[serde(skip)]
    pub closed: Vec<Tab>,
}

/// The usual time a hidden tab stays awake, so that going back to it is
/// instant, and how many may do so at once: running through a lot of tabs
/// would otherwise keep all of them in memory.
const MINUTE: u64 = 60;
const AWAKE: usize = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub sleep_after_secs: u64,
    pub block_ads: bool,
    /// Split view stacks its two pages instead of placing them side by side.
    pub split_rows: bool,
    pub sidebar_width: f64,
    pub compact: bool,
    /// Tabs in a row along the top instead of a sidebar.
    pub top_tabs: bool,
    pub search: String,
    /// Whether pages try Servo first. Older files said "engine" and had it on
    /// for everyone, which is not carried over.
    pub servo: bool,
    /// A built-in design by name, or a kept picture; see wallpaper.rs.
    pub wallpaper: String,
    /// Who made the picture, and where it came from.
    pub wallpaper_credit: String,
    pub wallpaper_source: String,
    /// How much of the picture shows behind the tabs, in percent.
    pub wallpaper_show: u8,
    pub download_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sleep_after_secs: MINUTE,
            block_ads: true,
            split_rows: false,
            sidebar_width: 248.0,
            compact: false,
            top_tabs: false,
            search: "duckduckgo".into(),
            servo: false,
            wallpaper: String::new(),
            wallpaper_credit: String::new(),
            wallpaper_source: String::new(),
            wallpaper_show: 40,
            download_dir: None,
        }
    }
}

impl Settings {
    /// Whether the sidebar is tucked away. Top tabs have no sidebar to tuck.
    pub fn collapsed(&self) -> bool {
        self.compact && !self.top_tabs
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub profiles: Vec<Profile>,
    pub current: u64,
    pub next_id: u64,
    /// Profiles whose windows were open.
    #[serde(default)]
    pub open: Vec<u64>,
    #[serde(default)]
    pub routes: Vec<Route>,
    /// Whether to ask who is browsing when the app opens. Only matters with
    /// more than one profile.
    #[serde(default = "yes")]
    pub ask_profile: bool,
    /// Whether pages skip the script engine's largest compile stage.
    #[serde(default = "yes")]
    pub light: bool,
    /// Whether the window shows how much memory the app is using.
    #[serde(default = "yes")]
    pub show_memory: bool,
    /// Whether hidden tabs were given their minute. Older versions put them to
    /// sleep right away unless told otherwise.
    #[serde(default)]
    pub minute: bool,
    /// Mods made here, or that someone agreed to turn on after reading what
    /// they can do.
    #[serde(default)]
    pub trusted_mods: Vec<String>,
    /// Older versions kept these once for all profiles. Read, never written.
    #[serde(default, rename = "settings", skip_serializing)]
    old_settings: Option<Settings>,
    #[serde(default, rename = "boosts", skip_serializing)]
    old_boosts: Vec<Boost>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Suggestion {
    pub kind: &'static str,
    pub title: String,
    pub url: String,
    pub tab: Option<u64>,
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("the system random source is unavailable");
    b
}

#[cfg(debug_assertions)]
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Profile {
    fn new(id: u64, name: &str, color: &str) -> Self {
        Self {
            id,
            name: name.into(),
            color: color.into(),
            store: random_bytes(),
            crypto_key: random_bytes(),
            control: false,
            tabs: vec![],
            active: None,
            split: None,
            folders: vec![],
            bookmarks: vec![],
            history: vec![],
            settings: Settings::default(),
            boosts: vec![],
            extensions: vec![],
            mods: vec![],
            sites: HashMap::new(),
            closed: vec![],
        }
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Tabs on screen when this profile is showing.
    pub fn visible(&self) -> Vec<u64> {
        self.active.into_iter().chain(self.split).collect()
    }

    pub fn activate(&mut self, id: u64) {
        if self.tab(id).is_none() {
            return;
        }
        if self.split == Some(id) {
            self.split = None;
        }
        let now = Some(Instant::now());
        if let Some(old) = self.active {
            self.tabs.iter_mut().filter(|t| t.id == old).for_each(|t| t.last_active = now);
        }
        self.active = Some(id);
        self.tabs.iter_mut().filter(|t| t.id == id).for_each(|t| t.last_active = now);
    }

    pub fn close(&mut self, id: u64) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        let tab = self.tabs.remove(i);
        self.closed.push(tab);
        if self.closed.len() > CLOSED_LIMIT {
            self.closed.remove(0);
        }
        if self.split == Some(id) {
            self.split = None;
        }
        if self.active == Some(id) {
            self.active = None;
            let next = self.split.take().or_else(|| self.tabs.get(i).or_else(|| self.tabs.last()).map(|t| t.id));
            if let Some(n) = next {
                self.activate(n);
            }
        }
    }

    fn site(&self, host: &str) -> Option<&Site> {
        let near = |(h, _): &(&String, &Site)| host == *h || host.strip_suffix(h.as_str()).is_some_and(|r| r.ends_with('.'));
        self.sites.get(host).or_else(|| self.sites.iter().filter(near).find(|(_, s)| s.bad.is_some()).map(|(_, s)| s))
    }

    /// Which engine should show this page.
    pub fn pick(&self, url: &str) -> Pick {
        let web = url.starts_with("http://") || url.starts_with("https://");
        let Some(host) = host(url).filter(|_| web && self.settings.servo) else { return Pick::System };
        match self.site(&host) {
            Some(s) if s.chosen => return if s.bad.is_some() { Pick::System } else { Pick::Servo },
            Some(s) if s.servo == servo::VERSION => return if s.bad.is_some() { Pick::System } else { Pick::Servo },
            _ => {}
        }
        let away = servo::AWAY.iter().any(|h| host == *h || host.strip_suffix(h).is_some_and(|r| r.ends_with('.')));
        if away { Pick::System } else { Pick::Unknown }
    }

    /// Every host the system's engine should show.
    pub fn away(&self) -> Vec<String> {
        let failed = self.sites.iter().filter(|(_, s)| s.bad.is_some() && (s.chosen || s.servo == servo::VERSION)).map(|(h, _)| h.clone());
        let known = servo::AWAY.iter().map(ToString::to_string);
        known.filter(|h| !self.sites.get(h).is_some_and(|s| s.chosen && s.bad.is_none())).chain(failed).collect()
    }

    pub fn boost(&self, url: &str) -> Option<&Boost> {
        let host = host(url)?;
        self.boosts.iter().find(|b| b.host == host)
    }

    pub fn boost_mut(&mut self, host: &str) -> &mut Boost {
        let i = self.boosts.iter().position(|b| b.host == host).unwrap_or_else(|| {
            self.boosts.push(Boost { host: host.into(), ..Default::default() });
            self.boosts.len() - 1
        });
        &mut self.boosts[i]
    }

    pub fn step(&mut self, by: isize) {
        let n = self.tabs.len() as isize;
        let Some(i) = self.tabs.iter().position(|t| Some(t.id) == self.active) else { return };
        let id = self.tabs[(i as isize + by).rem_euclid(n) as usize].id;
        self.activate(id);
    }

    pub fn record_visit(&mut self, url: &str, title: &str) {
        if !url.starts_with("http") {
            return;
        }
        let mut v = match self.history.iter().position(|v| v.url == url) {
            Some(i) => self.history.remove(i),
            None => Visit { url: url.into(), title: String::new(), count: 0, last: 0 },
        };
        v.count += 1;
        v.last = now_secs();
        if !title.is_empty() {
            v.title = title.into();
        }
        self.history.push(v);
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
    }

    pub fn suggest(&self, query: &str) -> Vec<Suggestion> {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(Into::into).collect();
        let hit = |title: &str, url: &str| {
            let hay = format!("{title} {url}").to_lowercase();
            words.iter().all(|w| hay.contains(w))
        };
        let mut out: Vec<Suggestion> = vec![];
        let mut add = |kind, title: &str, url: &str, tab| {
            if out.len() < 7 && !out.iter().any(|s: &Suggestion| s.url == url) {
                let title = if title.is_empty() { url } else { title };
                out.push(Suggestion { kind, title: title.into(), url: url.into(), tab });
            }
        };
        if !words.is_empty() {
            for t in self.tabs.iter().filter(|t| hit(&t.title, &t.url)).take(3) {
                add("tab", &t.title, &t.url, Some(t.id));
            }
        }
        for b in self.bookmarks.iter().filter(|b| hit(&b.title, &b.url)).take(3) {
            add("bookmark", &b.title, &b.url, None);
        }
        let mut seen: Vec<&Visit> = self.history.iter().filter(|v| hit(&v.title, &v.url)).collect();
        seen.sort_by_key(|v| std::cmp::Reverse((v.count.min(20) as u64 * 86_400) + v.last));
        for v in seen {
            add("history", &v.title, &v.url, None);
        }
        out
    }
}

impl State {
    pub fn fresh() -> Self {
        Self {
            profiles: vec![Profile::new(1, "Personal", "#c96f4a")],
            current: 1,
            next_id: 2,
            open: vec![],
            routes: vec![],
            ask_profile: true,
            light: true,
            show_memory: true,
            minute: true,
            trusted_mods: vec![],
            old_settings: None,
            old_boosts: vec![],
        }
    }

    /// Loads saved state. An unreadable file is set aside, never overwritten.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else { return Self::fresh() };
        match serde_json::from_str::<State>(&text) {
            Ok(mut s) if !s.profiles.is_empty() => {
                if s.profile(s.current).is_none() {
                    s.current = s.profiles[0].id;
                }
                let (settings, boosts) = (s.old_settings.take(), std::mem::take(&mut s.old_boosts));
                for p in &mut s.profiles {
                    if let Some(old) = &settings {
                        p.settings = old.clone();
                    }
                    p.boosts.extend(boosts.iter().cloned());
                    if !s.minute && p.settings.sleep_after_secs == 0 {
                        p.settings.sleep_after_secs = MINUTE;
                    }
                }
                s.minute = true;
                s
            }
            _ => {
                let _ = fs::rename(path, path.with_extension(format!("broken-{}", now_secs())));
                Self::fresh()
            }
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        write_private(&tmp, &serde_json::to_vec(self)?)?;
        fs::rename(tmp, path)
    }

    pub fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn profile(&self, id: u64) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: u64) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn cur(&self) -> &Profile {
        self.profile(self.current).unwrap_or(&self.profiles[0])
    }

    pub fn cur_mut(&mut self) -> &mut Profile {
        let i = self.profiles.iter().position(|p| p.id == self.current).unwrap_or(0);
        &mut self.profiles[i]
    }

    pub fn owner(&self, tab: u64) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.tab(tab).is_some())
    }

    pub fn owner_mut(&mut self, tab: u64) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.tab(tab).is_some())
    }

    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.profiles.iter_mut().flat_map(|p| p.tabs.iter_mut()).find(|t| t.id == id)
    }

    pub fn add_tab(&mut self, profile: u64, url: &str) -> Option<u64> {
        let id = self.new_id();
        let p = self.profile_mut(profile)?;
        p.tabs.push(Tab {
            id,
            url: url.into(),
            title: String::new(),
            pinned: false,
            home: None,
            name: None,
            folder: None,
            scroll: 0.0,
            last_active: Some(Instant::now()),
        });
        Some(id)
    }

    /// Starts out with the current profile's settings.
    pub fn add_profile(&mut self, name: &str, color: &str) -> u64 {
        let id = self.new_id();
        let settings = self.cur().settings.clone();
        self.profiles.push(Profile { settings, ..Profile::new(id, name, color) });
        id
    }

    /// The profile a site is routed to, if any.
    pub fn route(&self, url: &str) -> Option<u64> {
        let host = host(url)?;
        let hit = |r: &&Route| host == r.host || host.ends_with(&format!(".{}", r.host));
        self.routes.iter().find(hit).map(|r| r.profile).filter(|p| self.profile(*p).is_some())
    }

    /// Which awake tabs have been out of sight long enough to sleep, least
    /// recently used first.
    pub fn sleepers(&self, awake: &[u64], on_screen: &[u64], now: Instant) -> Vec<u64> {
        let mut idle = vec![];
        for p in &self.profiles {
            let limit = Duration::from_secs(p.settings.sleep_after_secs);
            let most = if p.settings.sleep_after_secs <= MINUTE { AWAKE } else { usize::MAX };
            let hidden = p.tabs.iter().filter(|t| awake.contains(&t.id) && !on_screen.contains(&t.id));
            let mut hidden: Vec<_> =
                hidden.map(|t| (t.last_active.map_or(Duration::MAX, |l| now.saturating_duration_since(l)), t.id)).collect();
            hidden.sort();
            idle.extend(hidden.into_iter().enumerate().filter(|(i, t)| *i >= most || t.0 >= limit).map(|(_, t)| t));
        }
        idle.sort_by_key(|i| std::cmp::Reverse(i.0));
        idle.into_iter().map(|t| t.1).collect()
    }
}

/// Writes a file only the current user can read (on Windows the per-user
/// app data folder already guarantees that).
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(data)
}

/// Colors new folders take in turn.
pub const FOLDER_COLORS: [&str; 8] = ["#4a7dc9", "#5b9a6b", "#c9a14a", "#c94a6d", "#9a5bb0", "#3f9c9c", "#d0753c", "#7d7a75"];

/// The color if it is a plain "#rrggbb", otherwise none.
pub fn clean_color(c: &str) -> String {
    let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|d| d.is_ascii_hexdigit());
    if ok { c.to_lowercase() } else { String::new() }
}

/// The site part of an address, without a leading "www.".
pub fn host(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    Some(u.host_str()?.trim_start_matches("www.").to_lowercase())
}

/// Turns what was typed in the address bar into a URL.
pub fn resolve(input: &str, engine: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(u) = Url::parse(s)
        && matches!(u.scheme(), "http" | "https" | "file")
    {
        return Some(u.into());
    }
    if !s.contains(char::is_whitespace) && !s.contains('@') {
        let host_text = s.split(['/', '?', '#']).next().unwrap_or("");
        let name = host_text.rsplit_once(':').map_or(host_text, |(h, _)| h);
        if let Ok(u) = Url::parse(&format!("https://{s}")) {
            let full_ip = name.split('.').count() == 4 || name.starts_with('[');
            let local = match u.host() {
                Some(Host::Domain("localhost")) => true,
                Some(Host::Ipv4(_) | Host::Ipv6(_)) => full_ip,
                _ => false,
            };
            if local {
                return Url::parse(&format!("http://{s}")).ok().map(Into::into);
            }
            let tld = name.rsplit('.').next().unwrap_or("");
            if name.contains('.') && tld.len() > 1 && tld.chars().all(char::is_alphabetic) {
                return Some(u.into());
            }
        }
    }
    let base = match engine {
        "google" => "https://www.google.com/search",
        "bing" => "https://www.bing.com/search",
        _ => "https://duckduckgo.com/",
    };
    Url::parse_with_params(base, [("q", s)]).ok().map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tabs(n: usize) -> (State, Vec<u64>) {
        let mut s = State::fresh();
        let ids = (0..n).map(|i| s.add_tab(1, &format!("https://site{i}.com/")).unwrap()).collect();
        (s, ids)
    }

    #[test]
    fn address_bar() {
        let r = |s| resolve(s, "duckduckgo").unwrap();
        assert_eq!(r("example.com"), "https://example.com/");
        assert_eq!(r("http://a.com/x"), "http://a.com/x");
        assert_eq!(r("localhost:3000/a"), "http://localhost:3000/a");
        assert_eq!(r("127.0.0.1:80"), "http://127.0.0.1/");
        assert_eq!(r("rust lang"), "https://duckduckgo.com/?q=rust+lang");
        assert_eq!(r("3.14"), "https://duckduckgo.com/?q=3.14");
        assert!(r("javascript:alert(1)").starts_with("https://duckduckgo.com/"));
        assert!(r("what is a.b c").starts_with("https://duckduckgo.com/"));
        assert_eq!(resolve("  ", "google"), None);
    }

    #[test]
    fn closing_picks_a_neighbour() {
        let (mut s, t) = with_tabs(3);
        let p = s.cur_mut();
        p.activate(t[1]);
        p.close(t[1]);
        assert_eq!(p.active, Some(t[2]));
        p.close(t[2]);
        assert_eq!(p.active, Some(t[0]));
        p.close(t[0]);
        assert_eq!(p.active, None);
        assert_eq!(p.closed.len(), 3);
    }

    #[test]
    fn closing_one_half_of_a_split_keeps_the_other() {
        let (mut s, t) = with_tabs(3);
        let p = s.cur_mut();
        p.activate(t[0]);
        p.split = Some(t[2]);
        p.close(t[0]);
        assert_eq!((p.active, p.split), (Some(t[2]), None));
    }

    #[test]
    fn tab_stepping_wraps() {
        let (mut s, t) = with_tabs(3);
        let p = s.cur_mut();
        p.activate(t[0]);
        p.step(-1);
        assert_eq!(p.active, Some(t[2]));
        p.step(1);
        assert_eq!(p.active, Some(t[0]));
    }

    #[test]
    fn sleeping_respects_limits_and_screen() {
        let (mut s, t) = with_tabs(4);
        let base = Instant::now();
        s.cur_mut().active = Some(t[0]);
        for (i, id) in t.iter().enumerate() {
            s.tab_mut(*id).unwrap().last_active = Some(base + Duration::from_secs(i as u64));
        }
        let soon = base + Duration::from_secs(10);
        s.cur_mut().settings.sleep_after_secs = 0;
        assert_eq!(s.sleepers(&t, &t[..1], soon), vec![t[1], t[2], t[3]]);
        assert_eq!(s.sleepers(&t[..2], &[], soon), vec![t[0], t[1]]);
        s.cur_mut().settings.sleep_after_secs = 9;
        assert_eq!(s.sleepers(&t, &[], soon), vec![t[0], t[1]]);
    }

    #[test]
    fn only_a_few_hidden_tabs_stay_awake() {
        let (mut s, t) = with_tabs(7);
        let base = Instant::now();
        for (i, id) in t.iter().enumerate() {
            s.tab_mut(*id).unwrap().last_active = Some(base + Duration::from_secs(i as u64));
        }
        let soon = base + Duration::from_secs(10);
        assert_eq!(s.cur_mut().settings.sleep_after_secs, 60);
        assert_eq!(s.sleepers(&t, &t[6..], soon), vec![t[0], t[1]]);
        assert_eq!(s.sleepers(&t[4..], &t[6..], soon), Vec::<u64>::new());
        s.cur_mut().settings.sleep_after_secs = 300;
        assert_eq!(s.sleepers(&t, &t[6..], soon), Vec::<u64>::new());
    }

    #[test]
    fn right_away_becomes_a_minute_once() {
        let path = std::env::temp_dir().join(format!("drift-minute-{}.json", std::process::id()));
        let mut s = State::fresh();
        s.cur_mut().settings.sleep_after_secs = 0;
        let mut old = serde_json::to_value(&s).unwrap();
        old.as_object_mut().unwrap().remove("minute");
        fs::write(&path, old.to_string()).unwrap();
        let mut s = State::load(&path);
        assert_eq!(s.cur_mut().settings.sleep_after_secs, 60);
        s.cur_mut().settings.sleep_after_secs = 0; // chosen since, so it stays
        s.save(&path).unwrap();
        assert_eq!(State::load(&path).cur_mut().settings.sleep_after_secs, 0);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn profiles_are_separate() {
        let (mut s, _) = with_tabs(1);
        let b = s.add_profile("Work", "#456");
        s.profile_mut(1).unwrap().record_visit("https://secret.com/", "Secret");
        assert_ne!(s.profile(1).unwrap().store, s.profile(b).unwrap().store);
        assert!(s.profile(b).unwrap().suggest("secret").is_empty());
        assert_eq!(s.profile(1).unwrap().suggest("secret").len(), 1);
    }

    #[test]
    fn folder_colors_are_checked_and_old_folders_load() {
        assert_eq!(clean_color("#4A7DC9"), "#4a7dc9");
        for bad in ["", "red", "#12345", "#12345g", "#fff;x:y", "#é1234"] {
            assert_eq!(clean_color(bad), "", "{bad}");
        }
        assert!(FOLDER_COLORS.iter().all(|c| clean_color(c) == *c));
        let old: Folder = serde_json::from_str(r#"{"id":1,"name":"A","open":true}"#).unwrap();
        assert_eq!(old.color, "");
    }

    #[test]
    fn routes_and_boosts_match_by_site() {
        let mut s = State::fresh();
        let work = s.add_profile("Work", "#456");
        s.routes.push(Route { host: "github.com".into(), profile: work });
        assert_eq!(s.route("https://www.github.com/a"), Some(work));
        assert_eq!(s.route("https://gist.github.com/"), Some(work));
        assert_eq!(s.route("https://notgithub.com/"), None);
        s.routes[0].profile = 999;
        assert_eq!(s.route("https://github.com/"), None);
        let p = s.cur_mut();
        p.boost_mut("a.com").dark = true;
        p.boost_mut("a.com").font = "Georgia".into();
        assert_eq!(p.boosts.len(), 1);
        assert!(p.boost("https://www.a.com/x").is_some_and(|b| b.dark));
        assert!(p.boost("https://b.a.com/x").is_none());
        assert!(s.profile(work).unwrap().boost("https://a.com/").is_none());
    }

    #[test]
    fn failed_sites_get_another_try_when_servo_is_updated() {
        let mut s = State::fresh();
        let p = s.cur_mut();
        let page = "https://www.shop.com/cart";
        assert_eq!(p.pick(page), Pick::System, "Servo is off until someone turns it on");
        p.settings.servo = true;
        let site = |servo: &str, bad: Option<&str>, chosen| Site { servo: servo.into(), bad: bad.map(Into::into), chosen };
        assert_eq!(p.pick(page), Pick::Unknown);
        p.sites.insert("shop.com".into(), site(servo::VERSION, None, false));
        assert_eq!(p.pick(page), Pick::Servo);
        p.sites.insert("shop.com".into(), site(servo::VERSION, Some("video"), false));
        assert_eq!((p.pick(page), p.pick("https://pay.shop.com/")), (Pick::System, Pick::System));
        assert_eq!(p.pick("https://notshop.com/"), Pick::Unknown);
        assert!(p.away().contains(&"shop.com".to_string()));
        p.sites.insert("shop.com".into(), site("0.1.0", Some("video"), false));
        assert_eq!(p.pick(page), Pick::Unknown);
        assert!(!p.away().contains(&"shop.com".to_string()));
        p.sites.insert("shop.com".into(), site("0.1.0", Some("chosen"), true));
        assert_eq!(p.pick(page), Pick::System);
        assert_eq!(p.pick("https://m.youtube.com/watch?v=1"), Pick::System);
        p.sites.insert("youtube.com".into(), site("0.1.0", None, true));
        assert_eq!(p.pick("https://www.youtube.com/"), Pick::Servo);
        assert!(!p.away().contains(&"youtube.com".to_string()));
        assert_eq!(p.pick("file:///a.html"), Pick::System);
        p.settings.servo = false;
        assert_eq!(p.pick("https://example.com/"), Pick::System);
    }

    #[test]
    fn settings_belong_to_a_profile_and_old_files_carry_over() {
        let dir = std::env::temp_dir().join(format!("drift-old-{}", now_secs()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("state.json");
        let mut s = State::fresh();
        s.add_profile("Work", "#456");
        let mut old = serde_json::to_value(&s).unwrap();
        assert!(old.get("settings").is_none());
        old["settings"] = serde_json::json!({ "search": "google", "compact": true, "engine": "servo" });
        old["boosts"] = serde_json::json!([{ "host": "a.com", "dark": true }]);
        old["profiles"][1].as_object_mut().unwrap().remove("settings");
        fs::write(&f, old.to_string()).unwrap();
        let mut s = State::load(&f);
        assert!(s.profiles.iter().all(|p| p.settings.search == "google" && p.settings.compact && !p.settings.servo && p.boosts.len() == 1));
        s.profiles[0].settings.search = "bing".into();
        s.profiles[1].settings.top_tabs = true;
        s.save(&f).unwrap();
        let s = State::load(&f);
        assert_eq!((s.profiles[0].settings.search.as_str(), s.profiles[1].settings.search.as_str()), ("bing", "google"));
        assert!(s.profiles[0].settings.collapsed() && !s.profiles[1].settings.collapsed());
        assert_eq!(s.profiles[0].boosts.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("drift-test-{}", now_secs()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("state.json");
        let (mut s, t) = with_tabs(2);
        s.cur_mut().activate(t[1]);
        s.save(&f).unwrap();
        s.save(&f).unwrap();
        let l = State::load(&f);
        assert_eq!((l.cur().tabs.len(), l.cur().active), (2, Some(t[1])));
        fs::write(&f, "garbage").unwrap();
        assert!(State::load(&f).cur().tabs.is_empty());
        assert!(fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("broken")));
        fs::remove_dir_all(dir).unwrap();
    }
}

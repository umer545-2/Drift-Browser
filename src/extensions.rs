//! Extensions from the Chrome and Firefox stores, or from a file: getting
//! them, checking what they ask for, and keeping them.
//!
//! Both stores use the same kind of package, a zip with a `manifest.json`.
//! Everything in one comes from a stranger, so nothing is trusted here. It is
//! unpacked into a waiting place, and only moves in once the person says yes.

use crate::downloads::{command, system_tool};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
};
use url::Url;

const MOST_BYTES: usize = 100_000_000;
const MOST_UNPACKED: u64 = 400_000_000;
const MOST_FILES: usize = 20_000;
/// The store only hands out packages that suit the Chrome asking for them.
const CHROME: &str = "143.0.7499.0";
const BROKEN: &str = "That isn't an extension Drift can open.";

/// What the Mac's engine does not offer to extensions.
#[cfg(target_os = "macos")]
const MISSING: &[(&str, &str)] = &[
    ("webRequestBlocking", "holding back requests"),
    ("nativeMessaging", "talking to an app on this computer"),
    ("sidePanel", "side panels"),
    ("sidebarAction", "side panels"),
    ("debugger", "debugging pages"),
    ("proxy", "changing the connection"),
    ("identity", "signing in through the browser"),
    ("downloads", "managing downloads"),
    ("history", "reading history"),
    ("bookmarks", "reading bookmarks"),
    ("management", "managing other extensions"),
    ("tabCapture", "recording tabs"),
    ("desktopCapture", "recording the screen"),
    ("offscreen", "hidden pages"),
    ("userScripts", "user scripts"),
    ("tabGroups", "tab groups"),
    ("notifications", "notifications"),
];
#[cfg(not(target_os = "macos"))]
const MISSING: &[(&str, &str)] = &[("nativeMessaging", "talking to an app on this computer"), ("sidebarAction", "side panels")];

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Chrome(String),
    Firefox(String),
}

/// An extension as a profile remembers it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Installed {
    pub key: String,
    pub name: String,
    pub version: String,
    pub about: String,
    /// The store page it came from. Empty for a file.
    pub source: String,
    pub on: bool,
    /// What it may do, in words.
    pub can: Vec<String>,
    /// Its own pages, which Windows opens as tabs.
    pub popup: String,
    pub options: String,
}

/// An unpacked extension waiting for a yes.
#[derive(Debug, Serialize)]
pub struct Offer {
    #[serde(flatten)]
    pub it: Installed,
    /// What it wants that will not work here.
    pub missing: Vec<&'static str>,
}

/// The extension a store page is about.
pub fn store_page(url: &str) -> Option<Source> {
    let url = Url::parse(url).ok().filter(|u| u.scheme() == "https")?;
    let parts: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match (url.host_str()?, &parts[..]) {
        ("chromewebstore.google.com", ["detail", rest @ ..]) | ("chrome.google.com", ["webstore", "detail", rest @ ..]) => {
            let id = rest.iter().take(2).find(|s| s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b)))?;
            Some(Source::Chrome((*id).into()))
        }
        ("addons.mozilla.org", [_, "firefox", "addon", slug, ..] | ["firefox", "addon", slug, ..]) if slug.len() < 200 => {
            Some(Source::Firefox((*slug).into()))
        }
        _ => None,
    }
}

/// Where a profile's extensions are kept.
pub fn home(data: &Path, profile: u64) -> PathBuf {
    data.join("extensions").join(profile.to_string())
}

/// The folder of one extension. Keys are our own: letters, digits and dashes.
pub fn folder(data: &Path, profile: u64, key: &str) -> Option<PathBuf> {
    let fine = !key.is_empty() && key.len() < 80 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    fine.then(|| home(data, profile).join("unpacked").join(key))
}

/// The picture for `<profile>/<key>`, with its kind.
pub fn icon(data: &Path, name: &str) -> Option<(Vec<u8>, &'static str)> {
    let (profile, key) = name.split_once('/')?;
    folder(data, profile.parse().ok()?, key)?;
    let bytes = fs::read(data.join("extensions").join(profile).join("icons").join(key)).ok()?;
    let kind = match &bytes[..] {
        [0x89, b'P', ..] => "image/png",
        [0xff, 0xd8, ..] => "image/jpeg",
        [b'R', b'I', b'F', b'F', ..] => "image/webp",
        _ => "image/svg+xml",
    };
    Some((bytes, kind))
}

fn curl(url: &str) -> Result<Vec<u8>, String> {
    // Tests use a server on this computer.
    let local = cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:");
    let kinds = if local { "=http" } else { "=https" };
    let out = command(system_tool("curl"))
        .args(["-fsSL", "--proto", kinds, "--proto-redir", kinds, "--max-redirs", "5", "--max-time", "120"])
        .args(["--max-filesize", &MOST_BYTES.to_string(), "-A", "Drift", "--", url])
        .output()
        .map_err(|e| format!("Could not start curl: {e}"))?;
    match out.status.code() {
        Some(0) if out.stdout.is_empty() => Err("The store has no version of this extension for Drift.".into()),
        Some(0) => Ok(out.stdout),
        Some(63) => Err("That extension is too large.".into()),
        Some(28) => Err("That took too long. Try again.".into()),
        _ => Err("The store did not hand over this extension. It may be paid, private or gone.".into()),
    }
}

/// Gets an extension from its store and unpacks it to wait for a yes.
pub fn get(data: &Path, profile: u64, page: &str) -> Result<Offer, String> {
    match store_page(page).ok_or("That isn't an extension's page.")? {
        Source::Chrome(id) => {
            let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
            let os = if cfg!(windows) { "win" } else { "mac" };
            let bytes = curl(&format!(
                "https://clients2.google.com/service/update2/crx?response=redirect&os={os}&arch={arch}&os_arch={arch}&prod=chromecrx\
                 &prodchannel=stable&prodversion={CHROME}&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
            ))?;
            offer(data, profile, &bytes, Some(id.clone()), format!("https://chromewebstore.google.com/detail/{id}"))
        }
        Source::Firefox(slug) => {
            let bytes = curl(&format!("https://addons.mozilla.org/api/v5/addons/addon/{slug}/"))?;
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| "The store's answer made no sense.")?;
            if v["type"] != "extension" {
                return Err("Only extensions can be added, not themes or other add-ons.".into());
            }
            let file = &v["current_version"]["file"];
            let (Some(number), Some(url), Some(want)) = (v["id"].as_u64(), file["url"].as_str(), file["hash"].as_str()) else {
                return Err("This extension has no version to download.".into());
            };
            if !url.starts_with("https://addons.mozilla.org/") {
                return Err(BROKEN.into());
            }
            let bytes = curl(url)?;
            if want != format!("sha256:{}", hex(&Sha256::digest(&bytes))) {
                return Err("The download did not match the store's checksum, so it was thrown away.".into());
            }
            offer(data, profile, &bytes, Some(format!("firefox-{number}")), format!("https://addons.mozilla.org/firefox/addon/{slug}/"))
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Unpacks a package to wait for a yes. Without a store, its name is its key.
pub fn offer(data: &Path, profile: u64, bytes: &[u8], key: Option<String>, source: String) -> Result<Offer, String> {
    let dir = home(data, profile).join("new");
    let _ = fs::remove_dir_all(&dir);
    let made = unpack(bytes, &dir).and_then(|()| read(&dir, key, source));
    match &made {
        Ok((_, picture)) => {
            let icons = home(data, profile).join("icons");
            let _ = fs::create_dir_all(&icons);
            let _ = fs::write(icons.join("offer"), picture);
        }
        Err(_) => drop(fs::remove_dir_all(&dir)),
    }
    made.map(|(o, _)| o)
}

/// Chrome's packages are a zip behind a signature.
fn body(b: &[u8]) -> Option<&[u8]> {
    if !b.starts_with(b"Cr24") {
        return Some(b);
    }
    let n = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize);
    match n(4)? {
        2 => b.get(16usize.checked_add(n(8)?)?.checked_add(n(12)?)?..),
        3 => b.get(12usize.checked_add(n(8)?)?..),
        _ => None,
    }
}

fn unpack(bytes: &[u8], to: &Path) -> Result<(), String> {
    let bad = |_| BROKEN.to_string();
    let mut zip = zip::ZipArchive::new(Cursor::new(body(bytes).ok_or(BROKEN)?)).map_err(bad)?;
    if zip.len() > MOST_FILES {
        return Err("That extension has too many files.".into());
    }
    // Zips made by hand often have everything inside one folder.
    let top = zip
        .file_names()
        .flatten()
        .filter(|n| *n == "manifest.json" || n.ends_with("/manifest.json"))
        .min_by_key(|n| n.matches('/').count())
        .map(|n| PathBuf::from(n.trim_end_matches("manifest.json")))
        .ok_or(BROKEN)?;
    let mut room = MOST_UNPACKED;
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(bad)?;
        let name = f.enclosed_name().ok_or(BROKEN)?;
        let odd = |c: Component| !matches!(&c, Component::Normal(s) if !s.to_string_lossy().contains([':', '\\', '\0']));
        if f.is_symlink() || name.components().any(odd) {
            return Err(BROKEN.into());
        }
        // Chrome's own notes about the package, which it refuses to load.
        let Some(name) = name.strip_prefix(&top).ok().filter(|n| !n.starts_with("_metadata") && !f.is_dir()) else { continue };
        let path = to.join(name);
        fs::create_dir_all(path.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
        let mut out = fs::File::create(&path).map_err(|e| e.to_string())?;
        let wrote = std::io::copy(&mut f.take(room + 1), &mut out).map_err(|_| BROKEN)?;
        room = room.checked_sub(wrote).ok_or("That extension is too large.")?;
    }
    Ok(())
}

/// Reads JSON the way browsers do for manifests: with comments, and with the
/// mark some editors put in front. The Mac's engine takes neither, so such a
/// file is written again without them.
fn json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    if let Ok(v) = serde_json::from_str(&text) {
        return Some(v);
    }
    let plain = no_comments(text.trim_start_matches('\u{feff}'));
    let v = serde_json::from_str(&plain).ok()?;
    fs::write(path, plain).ok()?;
    Some(v)
}

fn no_comments(s: &str) -> String {
    let (mut out, mut it, mut quoted) = (String::with_capacity(s.len()), s.chars().peekable(), false);
    while let Some(c) = it.next() {
        match (c, it.peek()) {
            ('\\', Some(_)) if quoted => {
                out.push(c);
                out.extend(it.next());
                continue;
            }
            ('"', _) => quoted = !quoted,
            ('/', Some('/')) if !quoted => {
                while it.next_if(|c| *c != '\n').is_some() {}
                continue;
            }
            ('/', Some('*')) if !quoted => {
                it.next();
                let mut last = ' ';
                for c in it.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

fn strings(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// A file the manifest names, if it really is inside the extension.
fn inside(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = Path::new(name.trim_start_matches(['/', '.']));
    name.components().all(|c| matches!(c, Component::Normal(_))).then(|| dir.join(name)).filter(|f| f.is_file())
}

fn read(dir: &Path, key: Option<String>, source: String) -> Result<(Offer, Vec<u8>), String> {
    let m = json(&dir.join("manifest.json")).filter(Value::is_object).ok_or(BROKEN)?;
    if !m["theme"].is_null() || !m["app"].is_null() {
        return Err("Only extensions can be added, not themes or apps.".into());
    }
    let words = m["default_locale"].as_str().and_then(|l| inside(dir, &format!("_locales/{l}/messages.json"))).and_then(|f| json(&f));
    // Names can point at a list of translations: __MSG_name__.
    let say = |v: &Value, most: usize| -> String {
        let s = v.as_str().unwrap_or_default();
        let found = s
            .strip_prefix("__MSG_")
            .and_then(|s| s.strip_suffix("__"))
            .and_then(|id| words.as_ref()?.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(id))?.1["message"].as_str());
        found.unwrap_or(s).chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().into()
    };
    let name = say(&m["name"], 80);
    if name.is_empty() {
        return Err(BROKEN.into());
    }
    let page = |v: &Value| v.as_str().map(|s| s.trim_start_matches('/').to_string()).unwrap_or_default();
    let action = [&m["action"], &m["browser_action"], &m["page_action"]].into_iter().find(|a| !a.is_null()).unwrap_or(&Value::Null);
    let options = if m["options_ui"].is_null() { &m["options_page"] } else { &m["options_ui"]["page"] };
    let (can, missing) = wants(&m);
    let picture = [&m["icons"], &action["default_icon"]].into_iter().find_map(|v| {
        // The smallest one that is still sharp in a list.
        let mut all: Vec<(u32, &str)> = match v {
            Value::String(s) => vec![(64, s)],
            v => v.as_object()?.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?))).collect(),
        };
        all.sort_unstable();
        let pick = all.iter().find(|(n, _)| *n >= 48).or(all.last())?.1;
        fs::read(inside(dir, pick)?).ok().filter(|b| b.len() < 2_000_000)
    });
    let it = Installed {
        key: key.unwrap_or_else(|| format!("file-{}", &hex(&Sha256::digest(name.as_bytes()))[..24])),
        name,
        version: say(&m["version"], 40),
        about: say(&m["description"], 300),
        source,
        on: true,
        can,
        popup: page(&action["default_popup"]),
        options: page(options),
    };
    Ok((Offer { it, missing }, picture.unwrap_or_default()))
}

/// What an extension may do once it is in, in words, and what it wants that
/// will not work.
fn wants(m: &Value) -> (Vec<String>, Vec<&'static str>) {
    let asked: BTreeSet<&str> = strings(&m["permissions"]).chain(m.get("sidebar_action").map(|_| "sidebarAction")).collect();
    let scripts = m["content_scripts"].as_array().into_iter().flatten().flat_map(|c| strings(&c["matches"]));
    let is_site = |s: &str| s.contains("://") || s == "<all_urls>";
    let sites: BTreeSet<&str> =
        asked.iter().copied().filter(|s| is_site(s)).chain(strings(&m["host_permissions"])).chain(scripts).filter_map(host).collect();
    let mut can = vec![];
    if sites.contains("*") {
        can.push("Read and change everything on every site you open, including what you type".into());
    } else if !sites.is_empty() {
        let shown: Vec<&str> = sites.iter().copied().take(6).collect();
        let more = if sites.len() > 6 { format!(" and {} more", sites.len() - 6) } else { String::new() };
        can.push(format!("Read and change your pages on {}{more}", shown.join(", ")));
    }
    let has = |names: &[&str]| names.iter().any(|n| asked.contains(n));
    for (names, words) in [
        (&["tabs", "webNavigation"][..], "See the addresses and titles of your open tabs"),
        (&["cookies"], "Read and change cookies on the sites it can use, which can include logins"),
        (&["webRequest"], "Watch what pages load on the sites it can use"),
        (&["declarativeNetRequest", "declarativeNetRequestWithHostAccess"], "Block or change what pages load"),
        (&["clipboardRead"], "Read what you copy"),
        (&["activeTab"], "Use the page you are on when you click it"),
    ] {
        if has(names) {
            can.push(words.into());
        }
    }
    let missing = MISSING.iter().filter(|(p, _)| asked.contains(p)).map(|(_, w)| *w).collect::<BTreeSet<_>>();
    (can, missing.into_iter().collect())
}

/// The site in a pattern like `*://*.example.com/*`. `*` is every site.
fn host(pattern: &str) -> Option<&str> {
    if pattern == "<all_urls>" {
        return Some("*");
    }
    let (kind, rest) = pattern.split_once("://")?;
    let host = rest.split('/').next()?;
    let host = host.strip_prefix("*.").unwrap_or(host);
    // A whole ending such as *.com is as good as everything.
    let wide = host.is_empty() || !host.contains('.') && pattern.contains("*.");
    if kind == "file" { None } else { Some(if wide { "*" } else { host }) }
}

/// Moves a waiting extension in. Its folder keeps its place when a newer
/// version comes, so that its settings are found again.
pub fn accept(data: &Path, profile: u64, key: &str) -> Result<(), String> {
    let to = folder(data, profile, key).ok_or(BROKEN)?;
    let base = home(data, profile);
    let old = base.join("old");
    let fail = |e: std::io::Error| format!("The extension could not be saved: {e}");
    fs::create_dir_all(to.parent().unwrap_or(&base)).map_err(fail)?;
    let _ = fs::remove_dir_all(&old);
    if to.exists() {
        fs::rename(&to, &old).map_err(fail)?;
    }
    if let Err(e) = fs::rename(base.join("new"), &to) {
        let _ = fs::rename(&old, &to);
        return Err(fail(e));
    }
    let _ = fs::remove_dir_all(&old);
    let _ = fs::rename(base.join("icons").join("offer"), base.join("icons").join(key));
    Ok(())
}

pub fn decline(data: &Path, profile: u64) {
    let base = home(data, profile);
    let _ = fs::remove_dir_all(base.join("new"));
    let _ = fs::remove_file(base.join("icons").join("offer"));
}

pub fn remove(data: &Path, profile: u64, key: &str) {
    if let Some(dir) = folder(data, profile, key) {
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_file(home(data, profile).join("icons").join(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pack(files: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, text) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn place(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("drift-ext-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn knows_store_pages() {
        let id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
        for url in [
            format!("https://chromewebstore.google.com/detail/dark-reader/{id}?hl=en"),
            format!("https://chromewebstore.google.com/detail/{id}"),
            format!("https://chrome.google.com/webstore/detail/dark-reader/{id}/reviews"),
        ] {
            assert_eq!(store_page(&url), Some(Source::Chrome(id.into())), "{url}");
        }
        for url in ["https://addons.mozilla.org/en-US/firefox/addon/darkreader/", "https://addons.mozilla.org/firefox/addon/darkreader"] {
            assert_eq!(store_page(url), Some(Source::Firefox("darkreader".into())), "{url}");
        }
        for url in [
            "https://chromewebstore.google.com/",
            "https://chromewebstore.google.com/category/extensions",
            "http://addons.mozilla.org/firefox/addon/a",
            "https://addons.mozilla.org.evil.com/firefox/addon/a",
            "https://evil.com/detail/eimadpbcbfnmbkopoojfekhnkhdbieeh",
        ] {
            assert_eq!(store_page(url), None, "{url}");
        }
    }

    #[test]
    fn installs_updates_and_removes() {
        let d = place("full");
        let manifest = |v: u8| {
            format!(
                "\u{feff}{{ // a comment\n\"manifest_version\":3,\"name\":\"__MSG_Name__\",\"default_locale\":\"en\",\"version\":\"{v}\",\
                 \"homepage_url\":\"https://a.com/*x*/\",/* more */\"icons\":{{\"16\":\"a.svg\",\"64\":\"/i/b.svg\"}},\"permissions\":[\"tabs\",\"debugger\"],\
                 \"host_permissions\":[\"*://*.example.com/*\"],\"action\":{{\"default_popup\":\"p.html\"}}}}"
            )
        };
        let words = "{\"name\":{\"message\":\"My Tool\"}}";
        let files =
            |m: &str| pack(&[("manifest.json", m), ("_locales/en/messages.json", words), ("i/b.svg", "<svg/>"), ("_metadata/x", "y")]);
        let mut crx = [&b"Cr24"[..], &3u32.to_le_bytes(), &4u32.to_le_bytes(), b"sign"].concat();
        crx.extend(files(&manifest(1)));
        let o = offer(&d, 7, &crx, None, String::new()).unwrap();
        assert_eq!((o.it.name.as_str(), o.it.version.as_str(), o.it.popup.as_str()), ("My Tool", "1", "p.html"));
        assert_eq!(o.it.can[0], "Read and change your pages on example.com");
        assert!(cfg!(windows) || o.missing == ["debugging pages"]);
        assert!(!home(&d, 7).join("new/_metadata").exists());
        accept(&d, 7, &o.it.key).unwrap();
        assert_eq!(icon(&d, &format!("7/{}", o.it.key)).unwrap(), (b"<svg/>".to_vec(), "image/svg+xml"));
        let new = offer(&d, 7, &files(&manifest(2)), None, String::new()).unwrap();
        assert_eq!((new.it.key.as_str(), new.it.version.as_str()), (o.it.key.as_str(), "2"));
        accept(&d, 7, &new.it.key).unwrap();
        assert!(fs::read_to_string(folder(&d, 7, &new.it.key).unwrap().join("manifest.json")).unwrap().contains("\"version\":\"2\""));
        remove(&d, 7, &new.it.key);
        assert!(!folder(&d, 7, &new.it.key).unwrap().exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn refuses_what_is_not_an_extension() {
        let d = place("bad");
        let ok = "{\"name\":\"a\",\"version\":\"1\"}";
        for (why, bytes) in [
            ("nothing", vec![]),
            ("a page", b"<html>no</html>".to_vec()),
            ("no manifest", pack(&[("a.txt", "b")])),
            ("a theme", pack(&[("manifest.json", "{\"name\":\"a\",\"theme\":{}}")])),
            ("no name", pack(&[("manifest.json", "{}")])),
            ("climbs out", pack(&[("manifest.json", ok), ("../../out.txt", "x")])),
            ("a hidden stream", pack(&[("manifest.json", ok), ("x/a.txt:evil", "x")])),
            ("cut short", b"Cr24\x03\0\0\0\xff\xff\xff\xff".to_vec()),
        ] {
            assert!(offer(&d, 1, &bytes, None, String::new()).is_err(), "{why}");
            assert!(!home(&d, 1).join("new").exists(), "{why}");
        }
        assert!(!d.join("extensions/out.txt").exists() && !d.join("out.txt").exists());
        for key in ["", "..", "a/b", "a\\b", "a.b"] {
            assert!(folder(&d, 1, key).is_none(), "{key}");
        }
        assert!(icon(&d, "../1").is_none());
        // Everything inside one folder is fine.
        assert_eq!(offer(&d, 1, &pack(&[("x/y/manifest.json", ok)]), None, String::new()).unwrap().it.name, "a");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn says_what_it_can_do() {
        let all = |v| wants(&v).0;
        assert!(all(serde_json::json!({ "permissions": ["<all_urls>"] }))[0].contains("every site"));
        assert!(all(serde_json::json!({ "content_scripts": [{ "matches": ["https://*/*"] }] }))[0].contains("every site"));
        assert!(all(serde_json::json!({ "host_permissions": ["*://*.com/*"] }))[0].contains("every site"));
        assert_eq!(all(serde_json::json!({ "permissions": ["storage"] })), Vec::<String>::new());
    }
}

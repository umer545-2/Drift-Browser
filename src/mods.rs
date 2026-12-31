//! Mods: folders of plain CSS and JavaScript that change how Drift looks and
//! what it can do. The files are shared by all profiles; each profile has its
//! own list of the ones it has on.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Component, Path, PathBuf},
};

/// What a mod can be made of. The first two change Drift itself, the others
/// the pages it shows.
pub const PARTS: [&str; 4] = ["interface.css", "interface.js", "page.css", "page.js"];
const NOTES: &str = "mod.json";
const SAVED: &str = "saved.json";
const BIGGEST_PART: u64 = 1 << 20;
const BIGGEST_FILE: u64 = 20 << 20;
const MOST_UNPACKED: u64 = 50 << 20;
const MOST_FILES: usize = 300;
const BROKEN: &str = "That file is not a Drift mod.";
pub const GUIDE: &str = include_str!("../MODS.md");

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notes {
    pub name: String,
    pub about: String,
    pub author: String,
    pub version: String,
    /// Sites its page files work on: "youtube.com", or "*" for all.
    pub sites: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mod {
    /// Its folder's name.
    #[serde(default)]
    pub key: String,
    #[serde(flatten)]
    pub notes: Notes,
    /// In the order of `PARTS`; empty when there is no such file.
    #[serde(default)]
    pub parts: [String; 4],
}

struct Example {
    notes: &'static str,
    parts: [&'static str; 4],
}

macro_rules! example {
    ($name:literal, $css:expr, $js:expr, $page_css:expr, $page_js:expr) => {
        Example { notes: include_str!(concat!("../mods/", $name, "/mod.json")), parts: [$css, $js, $page_css, $page_js] }
    };
}
const EXAMPLES: [Example; 5] = [
    example!("midnight", include_str!("../mods/midnight/interface.css"), "", "", ""),
    example!("paper", include_str!("../mods/paper/interface.css"), "", "", ""),
    example!("reading-time", "", include_str!("../mods/reading-time/interface.js"), "", ""),
    example!(
        "focus-timer",
        include_str!("../mods/focus-timer/interface.css"),
        include_str!("../mods/focus-timer/interface.js"),
        "",
        ""
    ),
    example!("calm-youtube", "", "", include_str!("../mods/calm-youtube/page.css"), ""),
];

/// The mods that come with Drift, to add or to learn from.
pub fn examples() -> Vec<Mod> {
    let made = |e: &Example| Mod {
        key: String::new(),
        notes: serde_json::from_str(e.notes).unwrap_or_default(),
        parts: e.parts.map(Into::into),
    };
    EXAMPLES.iter().map(made).collect()
}

pub fn home(data: &Path) -> PathBuf {
    data.join("mods")
}

/// Whether a name can be one of our folders, and nothing else.
fn good_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 60
        && !key.starts_with(['.', ' '])
        && !key.ends_with(['.', ' '])
        && key.chars().all(|c| c.is_alphanumeric() || " -_.".contains(c))
}

fn text(path: &Path, limit: u64) -> String {
    let mut s = String::new();
    let whole = fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= limit)
        && fs::File::open(path).is_ok_and(|f| f.take(limit).read_to_string(&mut s).is_ok());
    if whole { s } else { String::new() }
}

fn read(data: &Path, key: &str) -> Option<Mod> {
    let dir = home(data).join(key);
    let notes = fs::read_to_string(dir.join(NOTES)).ok()?;
    // A typo in the notes must not make the mod disappear.
    let mut notes: Notes = serde_json::from_str(notes.trim_start_matches('\u{feff}')).unwrap_or_default();
    if notes.name.trim().is_empty() {
        notes.name = key.into();
    }
    Some(Mod { key: key.into(), notes, parts: PARTS.map(|p| text(&dir.join(p), BIGGEST_PART)) })
}

pub fn all(data: &Path) -> Vec<Mod> {
    let mut list: Vec<Mod> = fs::read_dir(home(data))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|n| good_key(n))
        .filter_map(|n| read(data, &n))
        .collect();
    list.sort_by_key(|m| (m.notes.name.to_lowercase(), m.key.clone()));
    list
}

/// A free folder name that resembles the mod's name.
fn new_key(data: &Path, name: &str) -> String {
    let words: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).take(40).collect();
    let base = words.split_whitespace().collect::<Vec<_>>().join("-");
    let base = if base.is_empty() { "mod".into() } else { base };
    let free = |k: &String| !home(data).join(k).exists();
    std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}-{n}"))).find(free).unwrap_or(base)
}

/// Writes a mod and says where: over the one with its key, or as a new one.
pub fn save(data: &Path, m: &Mod) -> Result<String, String> {
    let wrong = |e: std::io::Error| format!("The mod could not be saved: {e}");
    if m.parts.iter().any(|p| p.len() as u64 > BIGGEST_PART) {
        return Err("That is too large for one file of a mod.".into());
    }
    let key = if m.key.is_empty() { new_key(data, &m.notes.name) } else { m.key.clone() };
    if !good_key(&key) {
        return Err("That mod's folder has an unusual name.".into());
    }
    let dir = home(data).join(&key);
    fs::create_dir_all(&dir).map_err(wrong)?;
    let put = |name: &str, body: &str| {
        let half = dir.join(format!(".{name}.new"));
        fs::write(&half, body).and_then(|()| fs::rename(&half, dir.join(name))).map_err(wrong)
    };
    for (name, body) in PARTS.iter().zip(&m.parts) {
        if !body.trim().is_empty() {
            put(name, body)?;
        } else if dir.join(name).exists() {
            fs::remove_file(dir.join(name)).map_err(wrong)?;
        }
    }
    put(NOTES, &serde_json::to_string_pretty(&m.notes).unwrap_or_default())?;
    Ok(key)
}

pub fn remove(data: &Path, key: &str) {
    if good_key(key) {
        let _ = fs::remove_dir_all(home(data).join(key));
    }
}

/// What a mod asked to remember.
pub fn saved(data: &Path, key: &str) -> Value {
    serde_json::from_str(&text(&home(data).join(key).join(SAVED), BIGGEST_PART)).unwrap_or_else(|_| json!({}))
}

pub fn keep(data: &Path, key: &str, values: &Value) {
    let (dir, body) = (home(data).join(key), values.to_string());
    if good_key(key) && dir.is_dir() && values.is_object() && body.len() as u64 <= BIGGEST_PART {
        let half = dir.join(format!(".{SAVED}.new"));
        let _ = fs::write(&half, body).and_then(|()| fs::rename(&half, dir.join(SAVED)));
    }
}

/// A picture or font of a mod, by "key/name", and its type.
pub fn file(data: &Path, name: &str) -> Option<(Vec<u8>, &'static str)> {
    let name = name.replace("%20", " ");
    let (key, rest) = name.split_once('/')?;
    let path = Path::new(rest);
    let kind = match path.extension()?.to_str()?.to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => return None,
    };
    if !good_key(key) || !plain(path) {
        return None;
    }
    let path = home(data).join(key).join(path);
    fs::metadata(&path).ok().filter(|m| m.is_file() && m.len() <= BIGGEST_FILE)?;
    Some((fs::read(path).ok()?, kind))
}

/// Whether a path only goes down, through ordinary names.
fn plain(path: &Path) -> bool {
    let fine = |c: Component| matches!(&c, Component::Normal(s) if !s.to_string_lossy().contains([':', '\\', '\0']));
    path.components().count() > 0 && path.components().all(fine)
}

/// Adds a mod from a zip. It stays off until someone turns it on.
pub fn import(data: &Path, bytes: &[u8]) -> Result<String, String> {
    let bad = |_| BROKEN.to_string();
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(bad)?;
    if zip.len() > MOST_FILES {
        return Err("That mod has too many files.".into());
    }
    // Zips made by hand often have everything inside one folder.
    let top = zip
        .file_names()
        .flatten()
        .filter(|n| *n == NOTES || n.ends_with("/mod.json"))
        .min_by_key(|n| n.matches('/').count())
        .map(|n| PathBuf::from(n.trim_end_matches(NOTES)))
        .ok_or(BROKEN)?;
    // Everything is read before anything is written.
    let (mut files, mut room) = (vec![], MOST_UNPACKED);
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(bad)?;
        let name = f.enclosed_name().ok_or(BROKEN)?;
        if f.is_symlink() || !plain(&name) {
            return Err(BROKEN.into());
        }
        let hidden = |p: &Path| p.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
        let Some(name) = name.strip_prefix(&top).ok().filter(|n| !f.is_dir() && !hidden(n) && *n != Path::new(SAVED)) else { continue };
        let (name, mut body) = (name.to_path_buf(), vec![]);
        f.take(room + 1).read_to_end(&mut body).map_err(|_| BROKEN)?;
        room = room.checked_sub(body.len() as u64).ok_or("That mod is too large.")?;
        files.push((name, body));
    }
    let notes = files.iter().find(|(n, _)| n == Path::new(NOTES)).map(|(_, b)| b.as_slice()).unwrap_or_default();
    let notes: Notes = serde_json::from_slice(notes).map_err(|e| format!("The mod's mod.json has a mistake: {e}"))?;
    let key = new_key(data, &notes.name);
    let dir = home(data).join(&key);
    let write = || {
        for (name, body) in &files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap_or(&dir))?;
            fs::write(path, body)?;
        }
        Ok(())
    };
    write().map_err(|e: std::io::Error| {
        let _ = fs::remove_dir_all(&dir);
        format!("The mod could not be saved: {e}")
    })?;
    Ok(key)
}

/// Packs a mod into a zip to share. What it remembered stays here.
pub fn export(data: &Path, key: &str, to: &Path) -> Result<PathBuf, String> {
    let wrong = |e: std::io::Error| format!("The mod could not be packed: {e}");
    if !good_key(key) {
        return Err(BROKEN.into());
    }
    let dir = home(data).join(key);
    let mut files = vec![];
    collect(&dir, &dir, &mut files).map_err(wrong)?;
    let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
    for name in files {
        let body = fs::read(dir.join(&name)).map_err(wrong)?;
        let inside = format!("{key}/{}", name.to_string_lossy().replace('\\', "/"));
        zip.start_file(inside, zip::write::SimpleFileOptions::default()).map_err(|e| e.to_string())?;
        zip.write_all(&body).map_err(wrong)?;
    }
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    fs::create_dir_all(to).map_err(wrong)?;
    let named = |n: u32| to.join(if n < 2 { format!("{key}.zip") } else { format!("{key} {n}.zip") });
    let path = (1..).map(named).find(|p| !p.exists()).ok_or(BROKEN)?;
    fs::write(&path, bytes).map_err(wrong)?;
    Ok(path)
}

fn collect(dir: &Path, top: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for f in fs::read_dir(dir)?.flatten() {
        let (path, kind, name) = (f.path(), f.file_type()?, f.file_name());
        if name.to_string_lossy().starts_with('.') || name == SAVED || out.len() >= MOST_FILES {
            continue;
        }
        if kind.is_dir() {
            collect(&path, top, out)?;
        } else if let (true, Ok(p)) = (kind.is_file(), path.strip_prefix(top)) {
            out.push(p.into());
        }
    }
    Ok(())
}

impl Mod {
    /// Whether it runs code of its own inside Drift.
    pub fn adds_features(&self) -> bool {
        !self.parts[1].trim().is_empty()
    }

    fn on_site(&self, host: &str) -> bool {
        self.notes.sites.iter().any(|s| {
            let s = s.trim().trim_start_matches("https://").trim_start_matches("http://");
            let s = s.trim_start_matches("*.").trim_start_matches("www.").trim_end_matches('/').to_lowercase();
            s == "*" || s == host || (!s.is_empty() && host.strip_suffix(s.as_str()).is_some_and(|h| h.ends_with('.')))
        })
    }
}

/// Puts the styles of these mods on a page and takes others off. Safe to run
/// again at any time. Empty for a page that never had any.
pub fn page_styles(on: &[&Mod], host: &str) -> String {
    let css: Vec<_> = on.iter().filter(|m| !m.parts[2].trim().is_empty() && m.on_site(host)).map(|m| (&m.key, &m.parts[2])).collect();
    // Each has a sheet of its own, so a slip in one cannot spoil the next.
    format!(
        "(()=>{{const want=new Map({}),had=window.__driftMods;if(!had&&!want.size)return;\
         const have=had??(Object.defineProperty(window,'__driftMods',{{value:new Map()}}),window.__driftMods);\
         for(const[k,s]of have)if(!want.has(k)){{have.delete(k);document.adoptedStyleSheets=document.adoptedStyleSheets.filter(x=>x!==s)}}\
         for(const[k,css]of want){{let s=have.get(k);if(!s)have.set(k,s=new CSSStyleSheet());s.replaceSync(css);\
         if(!document.adoptedStyleSheets.includes(s))document.adoptedStyleSheets=[...document.adoptedStyleSheets,s]}}}})()",
        json!(css)
    )
}

/// The scripts these mods run on a page that has loaded, once each. They are
/// separate, so a mistake in one does not stop the others.
pub fn page_scripts(on: &[&Mod], host: &str) -> Vec<String> {
    let wanted = on.iter().filter(|m| !m.parts[3].trim().is_empty() && m.on_site(host));
    wanted
        .map(|m| {
            let (key, code) = (json!(m.key), &m.parts[3]);
            format!(
                "if(!(window.__driftRan??=new Set()).has({key})){{window.__driftRan.add({key});(async()=>{{\n{code}\n}})().catch(e=>console.error('Mod '+{key}+':',e))}}"
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("drift-mods-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn sample() -> Mod {
        Mod {
            notes: Notes { name: "My Mod!".into(), sites: vec!["example.com".into()], ..Default::default() },
            parts: ["a{}".into(), String::new(), "b{}".into(), "x()".into()],
            ..Default::default()
        }
    }

    #[test]
    fn mods_are_saved_shared_and_removed() {
        let d = dir("share");
        assert_eq!(save(&d, &sample()).unwrap(), "my-mod");
        assert_eq!(save(&d, &sample()).unwrap(), "my-mod-2");
        let mut m = all(&d).remove(0);
        assert_eq!((m.key.as_str(), &m.parts), ("my-mod", &sample().parts));
        m.parts[0].clear();
        save(&d, &m).unwrap();
        assert!(!home(&d).join("my-mod/interface.css").exists());

        keep(&d, "my-mod", &json!({ "secret": 1 }));
        assert_eq!(saved(&d, "my-mod")["secret"], 1);
        fs::write(home(&d).join("my-mod/pic.png"), "p").unwrap();
        let zip = export(&d, "my-mod", &d.join("out")).unwrap();
        let key = import(&d, &fs::read(zip).unwrap()).unwrap();
        assert_eq!(key, "my-mod-3");
        assert_eq!(saved(&d, &key), json!({}), "what a mod remembers is not shared");
        assert_eq!(file(&d, "my-mod-3/pic.png").unwrap(), (b"p".to_vec(), "image/png"));

        remove(&d, "my-mod");
        assert_eq!(all(&d).len(), 2);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn nothing_outside_the_mods_folder_is_touched() {
        let d = dir("safe");
        save(&d, &sample()).unwrap();
        fs::write(d.join("state.png"), "private").unwrap();
        for name in ["../state.png", "my-mod/../../state.png", "my-mod/%2e%2e/state.png", "my-mod//etc/a.png", "my-mod/mod.json", ".."] {
            assert!(file(&d, name).is_none(), "{name}");
        }
        for key in ["..", ".", "", "a/b", "a\\b", "/tmp"] {
            remove(&d, key);
            assert!(save(&d, &Mod { key: key.into(), ..sample() }).is_err() || key.is_empty(), "{key}");
        }
        assert!(d.join("state.png").exists());
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, body) in [("mod.json", "{\"name\":\"x\"}"), ("../../evil.css", "x")] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        assert!(import(&d, &zip.finish().unwrap().into_inner()).is_err());
        assert!(import(&d, b"not a zip").is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn page_files_only_reach_their_sites() {
        let m = sample();
        for (host, yes) in [("example.com", true), ("shop.example.com", true), ("notexample.com", false), ("example.com.evil.io", false)] {
            assert_eq!(m.on_site(host), yes, "{host}");
            assert_eq!(page_scripts(&[&m], host).len(), usize::from(yes));
            assert_eq!(page_styles(&[&m], host).contains("b{}"), yes);
        }
        let everywhere = Mod { notes: Notes { sites: vec!["*".into()], ..Default::default() }, ..m.clone() };
        assert!(everywhere.on_site("a.b"));
        let nowhere = Mod { notes: Notes { sites: vec![" ".into()], ..Default::default() }, ..m };
        assert!(!nowhere.on_site("a.b"));
    }

    #[test]
    fn examples_are_complete() {
        for e in examples() {
            assert!(!e.notes.name.is_empty() && !e.notes.about.is_empty(), "{e:?}");
            assert!(e.parts.iter().any(|p| !p.is_empty()));
            assert_eq!(e.parts[2].is_empty() && e.parts[3].is_empty(), e.notes.sites.is_empty(), "{}", e.notes.name);
        }
    }
}

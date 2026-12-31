//! Wallpaper pictures: fetching, shrinking and keeping them.
//!
//! A photo straight from a camera takes about 100 MB once it is open. So every
//! picture is made as small as a window needs first, away from the browser's
//! own memory, and only that copy is kept.

use crate::downloads::{command, system_tool};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// How many pictures to ask for at a time.
const PAGE: u32 = 30;
/// The longest side of a kept picture, in pixels.
const SIDE: u32 = 1920;
const MOST_BYTES: usize = 60_000_000;
const MOST_PIXELS: u64 = 200_000_000;
const NOT_A_PICTURE: &str = "That isn't a picture Drift can open.";

/// A picture found by a search, all of it text from another site.
#[derive(Debug, Serialize, PartialEq)]
pub struct Found {
    pub thumb: String,
    pub url: String,
    pub credit: String,
    pub source: String,
}

/// The file of a kept picture. Names look like `own-3-1735560000000`: the
/// profile, and when it was added.
pub fn file(data: &Path, name: &str) -> Option<PathBuf> {
    let (profile, when) = name.strip_prefix("own-")?.split_once('-')?;
    let number = |s: &str| !s.is_empty() && s.len() < 21 && s.bytes().all(|b| b.is_ascii_digit());
    (number(profile) && number(when)).then(|| data.join("wallpapers").join(format!("{name}.jpg")))
}

/// Whether a file starts like one of the usual picture formats.
fn is_picture(b: &[u8]) -> bool {
    let brand = b.get(4..12).unwrap_or_default();
    b.starts_with(&[0xff, 0xd8, 0xff])
        || b.starts_with(b"\x89PNG\r\n")
        || b.starts_with(b"GIF8")
        || b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP")
        || [&b"ftypheic"[..], b"ftypheix", b"ftypmif1", b"ftypavif"].contains(&brand)
}

/// Keeps a small copy of a picture and returns its name.
pub fn add(data: &Path, profile: u64, bytes: &[u8]) -> Result<String, String> {
    if !is_picture(bytes) || bytes.len() > MOST_BYTES {
        return Err(NOT_A_PICTURE.into());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let name = format!("own-{profile}-{now}");
    let to = file(data, &name).ok_or("Drift could not name the picture.")?;
    let whole = to.with_extension("whole");
    let _ = fs::create_dir_all(to.parent().unwrap_or(data));
    fs::write(&whole, bytes).map_err(|e| format!("The picture could not be saved: {e}"))?;
    let made = shrink(&whole, &to);
    let _ = fs::remove_file(&whole);
    if made.is_err() {
        let _ = fs::remove_file(&to);
    }
    made.map(|()| name)
}

/// The Mac's own picture tool, which knows every format its Photos app does.
#[cfg(target_os = "macos")]
fn shrink(from: &Path, to: &Path) -> Result<(), String> {
    let run = |args: &[&str], out: Option<&Path>| {
        let mut c = command(system_tool("sips"));
        c.args(args).arg(from);
        if let Some(o) = out {
            c.arg("--out").arg(o);
        }
        c.output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let text = run(&["-g", "pixelWidth", "-g", "pixelHeight"], None).ok_or(NOT_A_PICTURE)?;
    let sizes: Vec<u64> = text.lines().filter_map(|l| l.split_once("pixel")?.1.split_once(": ")?.1.trim().parse().ok()).collect();
    let [w, h] = sizes[..] else { return Err(NOT_A_PICTURE.into()) };
    if w == 0 || h == 0 || w.saturating_mul(h) > MOST_PIXELS {
        return Err("That picture is too large.".into());
    }
    let side = SIDE.min(w.max(h) as u32).to_string();
    run(&["-Z", &side, "-s", "format", "jpeg", "-s", "formatOptions", "82"], Some(to)).ok_or(NOT_A_PICTURE)?;
    // The tool can report success without having written anything.
    if to.exists() { Ok(()) } else { Err(NOT_A_PICTURE.into()) }
}

#[cfg(not(target_os = "macos"))]
fn shrink(from: &Path, to: &Path) -> Result<(), String> {
    shrink_here(from, to)
}

#[cfg(any(test, not(target_os = "macos")))]
fn shrink_here(from: &Path, to: &Path) -> Result<(), String> {
    let bad = |_| NOT_A_PICTURE.to_string();
    let open = || image::ImageReader::open(from).and_then(|r| r.with_guessed_format()).map_err(|_| NOT_A_PICTURE.to_string());
    let (w, h) = open()?.into_dimensions().map_err(bad)?;
    if u64::from(w) * u64::from(h) > MOST_PIXELS {
        return Err("That picture is too large.".into());
    }
    let mut decoder = open()?.into_decoder().map_err(bad)?;
    let turned = image::ImageDecoder::orientation(&mut decoder).map_err(bad)?;
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(bad)?;
    if w.max(h) > SIDE {
        picture = picture.thumbnail(SIDE, SIDE);
    }
    picture.apply_orientation(turned);
    let mut out = fs::File::create(to).map_err(|e| e.to_string())?;
    let jpeg = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    picture.to_rgb8().write_with_encoder(jpeg).map_err(|e| e.to_string())
}

fn curl(url: &str, seconds: &str) -> Result<Vec<u8>, String> {
    // Tests use a server on this computer.
    let local = cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:");
    if !url.starts_with("https://") && !local {
        return Err("Only links that start with https:// work here.".into());
    }
    let kinds = if local { "=http" } else { "=https" };
    let out = command(system_tool("curl"))
        .args(["-fsSL", "--proto", kinds, "--proto-redir", kinds, "--max-redirs", "5", "--max-time", seconds])
        .args(["--max-filesize", &MOST_BYTES.to_string(), "-A", "Drift", "--", url])
        .output()
        .map_err(|e| format!("Could not start curl: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(out.stdout),
        Some(63) => Err("That picture is too large.".into()),
        Some(28) => Err("That took too long. Try again or pick another one.".into()),
        _ => Err("The site did not answer with a picture. Try another one.".into()),
    }
}

/// Fetches a picture from the web and keeps a small copy.
pub fn get(data: &Path, profile: u64, url: &str) -> Result<String, String> {
    add(data, profile, &curl(url.trim(), "60")?)
}

/// Searches the picture library behind Wikipedia, whose pictures are free to
/// use. It is asked through Wikipedia, which some networks allow when they do
/// not allow the library's own address.
pub fn find(words: &str, page: u32) -> Result<Vec<Found>, String> {
    // Colons and quotes would be read as search commands.
    let words: String = words.chars().take(100).map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let search = format!("{} filetype:bitmap filew:>1900 fileh:>1000", words.trim());
    let skip = ((page.clamp(1, 10) - 1) * PAGE).to_string();
    let count = PAGE.to_string();
    let ask = [
        ("action", "query"),
        ("format", "json"),
        ("formatversion", "2"),
        ("generator", "search"),
        ("gsrnamespace", "6"),
        ("gsrsearch", &search),
        ("gsrlimit", &count),
        ("gsroffset", &skip),
        ("prop", "imageinfo"),
        ("iiprop", "url|size|mime|extmetadata"),
        ("iiextmetadatafilter", "Artist|LicenseShortName"),
        ("iiurlwidth", "1920"),
    ];
    let url = url::Url::parse_with_params("https://en.wikipedia.org/w/api.php", ask).map_err(|e| e.to_string())?;
    let bytes = curl(url.as_str(), "20").map_err(|_| "The picture library did not answer. Try again in a moment.")?;
    let answer: Value = serde_json::from_slice(&bytes).map_err(|_| "The picture library sent something unexpected.")?;
    Ok(read(&answer))
}

/// The words in a piece of HTML.
fn plain(html: &str, most: usize) -> String {
    let mut inside = false;
    let text: String = html
        .chars()
        .filter(|c| {
            let keep = !inside && *c != '<';
            inside = *c == '<' || inside && *c != '>';
            keep
        })
        .collect();
    let text = text.replace("&amp;", "&").replace("&quot;", "\"").replace("&#039;", "'").replace("&nbsp;", " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(most).collect()
}

fn read(answer: &Value) -> Vec<Found> {
    let one = |v: &Value| {
        let i = &v["imageinfo"][0];
        let (w, h) = (i["width"].as_f64()?, i["height"].as_f64()?);
        if !(1.2..2.6).contains(&(w / h)) || !["image/jpeg", "image/png", "image/webp"].contains(&i["mime"].as_str()?) {
            return None;
        }
        // Only the library's own servers, which also have smaller copies.
        let url = i["thumburl"].as_str()?.split('?').next()?;
        let server = url.strip_prefix("https://")?.split('/').next()?;
        if !server.ends_with(".wikimedia.org") || !url.contains("/1920px-") {
            return None;
        }
        let file = v["title"].as_str()?.split_once(':')?.1;
        let title = plain(file.rsplit_once('.').map_or(file, |f| f.0), 80);
        let by = plain(i["extmetadata"]["Artist"]["value"].as_str().unwrap_or(""), 60);
        let license = plain(i["extmetadata"]["LicenseShortName"]["value"].as_str().unwrap_or("see the original"), 40);
        let by = if by.is_empty() { by } else { format!(" by {by}") };
        let mut source = url::Url::parse("https://en.wikipedia.org/wiki/").ok()?;
        source.path_segments_mut().ok()?.pop_if_empty().push(&format!("File:{}", file.replace(' ', "_")));
        let found = Found {
            thumb: url.replace("/1920px-", "/330px-"),
            url: url.into(),
            credit: format!("{title}{by}, {license}"),
            source: source.into(),
        };
        Some((v["index"].as_u64().unwrap_or(0), found))
    };
    let mut found: Vec<_> = answer["query"]["pages"].as_array().into_iter().flatten().filter_map(one).collect();
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

/// Reads the text form in which the interface hands over a file.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for b in text.trim_end_matches('=').bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn picture(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(vec![]);
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 90])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_are_shrunk_but_never_enlarged() {
        let dir = std::env::temp_dir().join(format!("drift-wall-{}", std::process::id()));
        for (from, to) in [((3000, 1500), (1920, 960)), ((640, 400), (640, 400))] {
            let name = add(&dir, 7, &picture(from.0, from.1)).unwrap();
            assert_eq!(image::image_dimensions(file(&dir, &name).unwrap()).unwrap(), to);
            // The way Windows does it.
            let (raw, small) = (dir.join("raw.png"), dir.join("small.jpg"));
            fs::write(&raw, picture(from.0, from.1)).unwrap();
            shrink_here(&raw, &small).unwrap();
            assert_eq!(image::image_dimensions(&small).unwrap(), to);
        }
        assert!(add(&dir, 7, b"<html>not a picture</html>").is_err());
        assert!(add(&dir, 7, b"\x89PNG\r\n\x1a\nbroken").is_err());
        let left = fs::read_dir(dir.join("wallpapers")).unwrap().count();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, 2, "only the finished copies stay");
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        let d = Path::new("/data");
        assert_eq!(file(d, "own-3-17"), Some("/data/wallpapers/own-3-17.jpg".into()));
        for bad in ["own-3-../../x", "own--1", "own-3-", "dusk", "", "own-3-1/2", "own-+1-2"] {
            assert_eq!(file(d, bad), None, "{bad}");
        }
    }

    #[test]
    fn search_results_keep_the_credit_and_drop_odd_ones() {
        let r = |n: u32, w: u32, mime: &str, thumb: &str| {
            json!({"title": format!("File:Lake {n}.jpg"), "index": n, "imageinfo": [{"width": w, "height": 2000, "mime": mime, "thumburl": thumb,
                "extmetadata": {"Artist": {"value": "<a href=\"//x\" title=\"1 > 0\">Ann &amp;\n Bo</a>"}, "LicenseShortName": {"value": "CC BY 4.0"}}}]})
        };
        let good = "https://thumb.wikimedia.org/a/1920px-L.jpg?utm=1";
        let list = [
            r(3, 3000, "image/jpeg", good),
            r(1, 3200, "image/jpeg", good),
            r(2, 1000, "image/jpeg", good),
            r(4, 3000, "image/tiff", good),
            r(5, 3000, "image/jpeg", "https://evil.com/1920px-L.jpg"),
            r(6, 3000, "image/jpeg", "https://evilwikimedia.org/1920px-L.jpg"),
            r(7, 3000, "image/jpeg", "http://thumb.wikimedia.org/1920px-L.jpg"),
        ];
        let found = read(&json!({"query": {"pages": list}}));
        assert_eq!(found.len(), 2);
        assert!(found[0].credit.starts_with("Lake 1 by ") && found[0].credit.ends_with("Ann & Bo, CC BY 4.0"), "{}", found[0].credit);
        assert_eq!(found[0].thumb, "https://thumb.wikimedia.org/a/330px-L.jpg");
        assert_eq!(found[1].source, "https://en.wikipedia.org/wiki/File:Lake_3.jpg");
        assert!(read(&json!({"error": {}})).is_empty());
    }

    #[test]
    fn files_arrive_whole() {
        assert_eq!(decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(decode("/+8=").unwrap(), [0xff, 0xef]);
        assert_eq!(decode("a b"), None);
    }
}

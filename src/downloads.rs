//! Video downloads (YouTube, Reels and more) through yt-dlp, run as a separate
//! program only while a download is active, so it costs no memory otherwise.

use crate::state::write_private;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    Best,
    P1080,
    P720,
    Audio,
}

#[derive(Clone, Debug, Serialize)]
pub struct Download {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub quality: Option<Quality>,
    /// starting, downloading, finishing, done, failed, cancelled
    pub status: &'static str,
    pub percent: Option<f64>,
    pub speed: Option<f64>,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub needs_login: bool,
    #[serde(skip)]
    pub pid: Option<u32>,
    #[serde(skip)]
    pub profile: u64,
}

#[derive(Debug)]
pub enum DlEvent {
    Pid(u32),
    Title(String),
    Progress { percent: Option<f64>, speed: Option<f64> },
    Finishing,
    Done(Option<PathBuf>),
    Failed(String),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// yt-dlp's name for the JavaScript runtime YouTube needs, and its path.
    pub js: Option<(String, PathBuf)>,
}

impl Tools {
    pub fn ready(&self) -> bool {
        self.ytdlp.is_some() && self.js.is_some() && (self.ffmpeg.is_some() || !cfg!(windows))
    }
}

pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c
}

fn find(name: &str, dir: &Path) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH").unwrap_or_default();
    // Apps opened from Finder do not inherit the shell's PATH.
    let extra = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    std::iter::once(dir.to_path_buf())
        .chain(env::split_paths(&path))
        .chain(extra.into_iter().filter(|_| cfg!(unix)))
        .filter(|d| d.is_absolute())
        .map(|d| d.join(&file))
        .find(|p| p.is_file())
}

pub fn find_tools(dir: &Path) -> Tools {
    let node = || {
        let p = find("node", dir)?;
        let out = command(&p).arg("--version").output().ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().trim_start_matches('v').to_string();
        (v.split('.').next()?.parse::<u32>().ok()? >= 22).then_some(("node".to_string(), p))
    };
    Tools { ytdlp: find("yt-dlp", dir), ffmpeg: find("ffmpeg", dir), js: find("deno", dir).map(|p| ("deno".to_string(), p)).or_else(node) }
}

pub fn system_tool(name: &str) -> PathBuf {
    if cfg!(windows) {
        let root = env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Path::new(&root).join("System32").join(format!("{name}.exe"))
    } else {
        Path::new("/usr/bin").join(name)
    }
}

fn fetch(url: &str, to: &Path) -> Result<(), String> {
    let out = command(system_tool("curl"))
        .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--retry", "2", "-o"])
        .arg(to)
        .arg(url)
        .output()
        .map_err(|e| format!("Could not start curl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("Download failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let (mut h, mut buf) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match f.read(&mut buf).map_err(|e| e.to_string())? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Finds the published hash for `file` in either a sums list or a
/// single-file listing (deno's Windows files print it as a labelled block).
fn published_hash(sums: &str, file: &str) -> Option<String> {
    let is_hash = |w: &&str| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit());
    let listed = sums.lines().find(|l| l.split_whitespace().any(|w| w.trim_start_matches('*') == file));
    let hash = |t: &str| t.split_whitespace().find(is_hash).map(str::to_lowercase);
    listed.and_then(hash).or_else(|| {
        let all: Vec<&str> = sums.split_whitespace().filter(is_hash).collect();
        (all.len() == 1).then(|| all[0].to_lowercase())
    })
}

fn fetch_verified(base: &str, file: &str, sums: &str, dir: &Path) -> Result<PathBuf, String> {
    let (to, list) = (dir.join(file), dir.join(format!("{file}.sums")));
    fetch(&format!("{base}/{sums}"), &list)?;
    let text = fs::read_to_string(&list).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&list);
    let want = published_hash(&text, file).ok_or(format!("No published checksum for {file}"))?;
    fetch(&format!("{base}/{file}"), &to)?;
    if sha256(&to)? != want {
        let _ = fs::remove_file(&to);
        return Err(format!("{file} did not match its published checksum, so it was discarded"));
    }
    Ok(to)
}

fn unzip(zip: &Path, dir: &Path) -> Result<(), String> {
    let ok = command(system_tool("tar")).arg("-xf").arg(zip).arg("-C").arg(dir).status();
    let _ = fs::remove_file(zip);
    ok.map_err(|e| e.to_string())?.success().then_some(()).ok_or("Could not unpack a download".into())
}

/// Installs whatever is missing into the app's own folder.
pub fn install_tools(dir: &Path, step: impl Fn(&str)) -> Result<Tools, String> {
    let tmp = dir.join("incoming");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let arm = cfg!(target_arch = "aarch64");
    let have = find_tools(dir);
    let place = |from: &Path, name: &str| -> Result<(), String> {
        let to = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        #[cfg(unix)]
        fs::set_permissions(from, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
        fs::rename(from, to).map_err(|e| e.to_string())
    };
    if have.ytdlp.is_none() {
        step("Getting yt-dlp (1 of 3)");
        let file = match (cfg!(windows), arm) {
            (true, true) => "yt-dlp_arm64.exe",
            (true, false) => "yt-dlp.exe",
            _ => "yt-dlp_macos",
        };
        let base = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
        place(&fetch_verified(base, file, "SHA2-256SUMS", &tmp)?, "yt-dlp")?;
    }
    if have.js.is_none() {
        step("Getting the YouTube helper (2 of 3)");
        let cpu = if arm { "aarch64" } else { "x86_64" };
        let os = if cfg!(windows) { "pc-windows-msvc" } else { "apple-darwin" };
        let file = format!("deno-{cpu}-{os}.zip");
        let base = "https://github.com/denoland/deno/releases/latest/download";
        let zip = fetch_verified(base, &file, &format!("{file}.sha256sum"), &tmp)?;
        unzip(&zip, &tmp)?;
        place(&tmp.join(format!("deno{}", env::consts::EXE_SUFFIX)), "deno")?;
    }
    if have.ffmpeg.is_none() && cfg!(windows) {
        step("Getting ffmpeg (3 of 3)");
        let name = format!("ffmpeg-master-latest-{}-gpl-shared", if arm { "winarm64" } else { "win64" });
        let base = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest";
        let zip = fetch_verified(base, &format!("{name}.zip"), "checksums.sha256", &tmp)?;
        unzip(&zip, &tmp)?;
        for f in fs::read_dir(tmp.join(&name).join("bin")).map_err(|e| e.to_string())?.flatten() {
            fs::rename(f.path(), dir.join(f.file_name())).map_err(|e| e.to_string())?;
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok(find_tools(dir))
}

/// Pages where the sidebar offers the download button.
pub fn is_video_page(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    let host = u.host_str().unwrap_or("").trim_start_matches("www.").trim_start_matches("m.");
    let p = u.path();
    match host {
        "youtube.com" | "music.youtube.com" => p == "/watch" || ["/shorts/", "/live/"].iter().any(|s| p.starts_with(s)),
        "youtu.be" | "fb.watch" | "vm.tiktok.com" => p.len() > 1,
        "instagram.com" => ["/reel/", "/reels/", "/p/", "/tv/"].iter().any(|s| p.contains(s)),
        "facebook.com" => ["/reel/", "/videos/", "/watch"].iter().any(|s| p.contains(s)),
        "tiktok.com" => p.contains("/video/"),
        "x.com" | "twitter.com" => p.contains("/status/"),
        "vimeo.com" => p[1..].chars().next().is_some_and(|c| c.is_ascii_digit()),
        _ => false,
    }
}

fn args(url: &str, q: Quality, dir: &Path, t: &Tools, cookies: Option<&Path>) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = [
        "--ignore-config",
        "--no-playlist",
        "--newline",
        "--progress",
        "--no-simulate",
        "--color",
        "no_color",
        "--encoding",
        "utf-8",
        "--no-mtime",
        "--progress-template",
        "download:DRIFT|%(progress.downloaded_bytes)s|%(progress.total_bytes,progress.total_bytes_estimate)s|%(progress.speed)s",
        "--print",
        "before_dl:DRIFT-TITLE|%(title)s",
        "--print",
        "after_move:DRIFT-FILE|%(filepath)s",
        "-o",
        "%(title).120B [%(id)s].%(ext)s",
    ]
    .map(Into::into)
    .to_vec();
    let mut add = |items: &[&str]| a.extend(items.iter().map(Into::into));
    if t.ffmpeg.is_none() {
        // Without ffmpeg, separate picture and sound cannot be joined.
        add(match q {
            Quality::Audio => &["-f", "ba[ext=m4a]/ba/b"],
            Quality::P720 => &["-f", "b", "-S", "res:720"],
            _ => &["-f", "b"],
        });
    } else {
        add(match q {
            Quality::Best => &["-f", "bv*+ba/b", "-S", "res,fps", "--merge-output-format", "mp4/mkv"],
            Quality::P1080 => &["-f", "bv*+ba/b", "-S", "res:1080,vcodec:h264,acodec:m4a", "--merge-output-format", "mp4"],
            Quality::P720 => &["-f", "bv*+ba/b", "-S", "res:720,vcodec:h264,acodec:m4a", "--merge-output-format", "mp4"],
            Quality::Audio => &["-f", "ba/b", "-x", "--audio-format", "m4a"],
        });
    }
    if cfg!(windows) {
        a.push("--windows-filenames".into());
    }
    let mut pair = |k: &str, v: &Path| a.extend([k.into(), v.into()]);
    pair("-P", dir);
    if let Some(f) = &t.ffmpeg {
        pair("--ffmpeg-location", f);
    }
    if let Some(c) = cookies {
        pair("--cookies", c);
    }
    if let Some((name, path)) = &t.js {
        let mut v = std::ffi::OsString::from(format!("{name}:"));
        v.push(path);
        a.extend(["--js-runtimes".into(), v]);
    }
    a.extend(["--".into(), url.into()]);
    a
}

#[derive(Debug, PartialEq)]
enum Line {
    Title(String),
    File(PathBuf),
    Progress(Option<f64>, Option<f64>),
    Finishing,
    Other,
}

fn parse(line: &str) -> Line {
    if let Some(t) = line.strip_prefix("DRIFT-TITLE|") {
        return Line::Title(t.into());
    }
    if let Some(f) = line.strip_prefix("DRIFT-FILE|") {
        return Line::File(f.into());
    }
    if let Some(p) = line.trim().strip_prefix("DRIFT|") {
        let n: Vec<Option<f64>> = p.split('|').map(|v| v.parse().ok()).collect();
        let percent = match n[..] {
            [Some(done), Some(total), ..] if total > 0.0 => Some((done / total * 100.0).min(100.0)),
            _ => None,
        };
        return Line::Progress(percent, n.get(2).copied().flatten());
    }
    if ["[Merger]", "[ExtractAudio]", "[VideoRemuxer]"].iter().any(|s| line.starts_with(s)) {
        return Line::Finishing;
    }
    Line::Other
}

pub fn wants_login(error: &str) -> bool {
    let e = error.to_lowercase();
    ["log in", "login", "sign in", "cookies", "rate-limit", "private"].iter().any(|s| e.contains(s))
}

fn friendly(stderr: &str) -> String {
    let last = stderr.lines().rev().find(|l| l.starts_with("ERROR:")).or_else(|| stderr.lines().last());
    let text = last.unwrap_or("The download stopped without saying why").trim_start_matches("ERROR:").trim();
    text.chars().take(300).collect()
}

/// Cookies in the format yt-dlp reads: domain, path, secure, expiry, name, value.
pub fn cookie_file(path: &Path, cookies: &[(String, String, bool, i64, String, String)]) -> std::io::Result<()> {
    let mut s = String::from("# Netscape HTTP Cookie File\n");
    for (domain, p, secure, expires, name, value) in cookies {
        let flag = |b: bool| if b { "TRUE" } else { "FALSE" };
        s += &format!("{domain}\t{}\t{p}\t{}\t{expires}\t{name}\t{value}\n", flag(domain.starts_with('.')), flag(*secure));
    }
    write_private(path, s.as_bytes())
}

pub fn start(url: String, q: Quality, dir: PathBuf, tools: Tools, cookies: Option<PathBuf>, send: impl Fn(DlEvent) + Send + 'static) {
    thread::spawn(move || {
        let result = run(&url, q, &dir, &tools, cookies.as_deref(), &send);
        if let Some(c) = cookies {
            let _ = fs::remove_file(c);
        }
        send(match result {
            Ok(path) => DlEvent::Done(path),
            Err(e) => DlEvent::Failed(e),
        });
    });
}

fn run(
    url: &str,
    q: Quality,
    dir: &Path,
    tools: &Tools,
    cookies: Option<&Path>,
    send: &impl Fn(DlEvent),
) -> Result<Option<PathBuf>, String> {
    let exe = tools.ytdlp.as_ref().ok_or("The download tools are not set up yet")?;
    let mut cmd = command(exe);
    cmd.args(args(url, q, dir, tools, cookies)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start yt-dlp: {e}"))?;
    send(DlEvent::Pid(child.id()));
    let mut err = child.stderr.take().ok_or("no error stream")?;
    let errors = thread::spawn(move || {
        let mut b = vec![];
        let _ = err.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut out = BufReader::new(child.stdout.take().ok_or("no output stream")?);
    let (mut file, mut last, mut raw) = (None, None::<Instant>, vec![]);
    while out.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
        match parse(String::from_utf8_lossy(&raw).trim_end()) {
            Line::Title(t) => send(DlEvent::Title(t)),
            Line::File(f) => file = Some(f),
            Line::Finishing => send(DlEvent::Finishing),
            Line::Progress(percent, speed) if last.is_none_or(|l| l.elapsed() > Duration::from_millis(300)) => {
                last = Some(Instant::now());
                send(DlEvent::Progress { percent, speed });
            }
            _ => {}
        }
        raw.clear();
    }
    let ok = child.wait().map_err(|e| e.to_string())?.success();
    let errors = errors.join().unwrap_or_default();
    if ok { Ok(file) } else { Err(friendly(&errors)) }
}

/// Stops a download and everything it started.
pub fn kill(pid: u32) {
    let _ = if cfg!(windows) {
        command(system_tool("taskkill")).args(["/T", "/F", "/PID", &pid.to_string()]).output()
    } else {
        command("/bin/kill").args(["-TERM", "--", &format!("-{pid}")]).output()
    };
}

/// A path in `dir` that does not overwrite an existing file.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = match clean.trim().trim_start_matches('.') {
        "" => "download",
        n => n,
    };
    let (stem, ext) = clean.rsplit_once('.').map_or((clean, String::new()), |(s, e)| (s, format!(".{e}")));
    let numbered = (1..).map(|i| dir.join(format!("{stem} ({i}){ext}")));
    std::iter::once(dir.join(clean)).chain(numbered).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_pages() {
        for u in [
            "https://www.youtube.com/watch?v=abc",
            "https://youtube.com/shorts/abc",
            "https://youtu.be/abc",
            "https://www.instagram.com/reel/Cx/",
            "https://www.instagram.com/someone/reel/Cx/",
            "https://www.tiktok.com/@a/video/1",
            "https://vimeo.com/123",
        ] {
            assert!(is_video_page(u), "{u}");
        }
        for u in
            ["https://www.youtube.com/", "https://instagram.com/someone", "https://evil.com/watch?v=1", "https://vimeo.com/", "nonsense"]
        {
            assert!(!is_video_page(u), "{u}");
        }
    }

    #[test]
    fn output_lines() {
        assert_eq!(parse("DRIFT|50|200|1000.5"), Line::Progress(Some(25.0), Some(1000.5)));
        assert_eq!(parse("DRIFT|50|NA|NA"), Line::Progress(None, None));
        assert_eq!(parse("DRIFT-TITLE|a | b"), Line::Title("a | b".into()));
        assert_eq!(parse("[Merger] Merging"), Line::Finishing);
        assert_eq!(parse("[youtube] x"), Line::Other);
    }

    #[test]
    fn a_url_can_never_be_read_as_an_option() {
        let a = args("--exec=evil", Quality::Best, Path::new("/d"), &Tools::default(), None);
        assert_eq!(a[a.len() - 2..], ["--", "--exec=evil"]);
    }

    #[test]
    fn checksums() {
        let (a, b) = ("a".repeat(64), "B".repeat(64));
        let list = format!("{a}  yt-dlp\n{b} *yt-dlp.exe\n");
        assert_eq!(published_hash(&list, "yt-dlp.exe"), Some(b.to_lowercase()));
        assert_eq!(published_hash(&list, "missing"), None);
        assert_eq!(published_hash(&format!("Algorithm : SHA256\nHash : {b}\nPath : C:\\x.zip"), "deno.zip"), Some(b.to_lowercase()));
    }

    #[test]
    fn file_names_are_safe() {
        let d = env::temp_dir();
        assert_eq!(free_path(&d, "../../etc/x.txt"), d.join("_.._etc_x.txt"));
        assert_eq!(free_path(&d, ".."), d.join("download"));
    }

    /// Drives the whole download path with a stand-in for yt-dlp.
    #[cfg(unix)]
    #[test]
    fn full_run_and_failure() {
        use std::{os::unix::fs::PermissionsExt, sync::mpsc};
        let d = env::temp_dir().join(format!("drift-dl-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let fake = d.join("yt-dlp");
        let go = |script: &str| {
            fs::write(&fake, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&fake, PermissionsExt::from_mode(0o755)).unwrap();
            let (tx, rx) = mpsc::channel();
            let t = Tools { ytdlp: Some(fake.clone()), ..Default::default() };
            start("https://x.com".into(), Quality::Best, d.clone(), t, None, move |e| tx.send(e).unwrap());
            rx.iter().collect::<Vec<_>>()
        };
        let ok = go("echo 'DRIFT-TITLE|Clip'; echo 'DRIFT|5|10|1'; echo '[Merger] x'; echo 'DRIFT-FILE|/tmp/clip.mp4'");
        assert!(matches!(&ok[1], DlEvent::Title(t) if t == "Clip"), "{ok:?}");
        assert!(matches!(ok[2], DlEvent::Progress { percent: Some(50.0), .. }));
        assert!(matches!(ok.last(), Some(DlEvent::Done(Some(p))) if p == Path::new("/tmp/clip.mp4")));
        let bad = go("echo 'WARNING: hm' >&2; echo 'ERROR: [instagram] login required' >&2; exit 1");
        assert!(matches!(bad.last(), Some(DlEvent::Failed(e)) if e == "[instagram] login required" && wants_login(e)));
        fs::remove_dir_all(d).unwrap();
    }
}

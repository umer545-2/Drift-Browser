# Drift

A small desktop browser for macOS and Windows, written in Rust. It has a Zen-style sidebar or Chrome-style tabs on top, separate profiles, a built-in downloader for YouTube videos and Instagram Reels, and an optional way for Claude to control it.

## Engines

Drift shows pages with the engine built into the system: WebKit, which is Safari's, on macOS and WebView2, which is Chromium, on Windows. macOS has no built-in Chromium.

On macOS you can turn on [Servo](https://servo.org), an experimental web engine written in Rust, under **Settings > Engine**. It is off unless you turn it on, for each profile. With Servo on:

- Sites Servo cannot show move to the Mac's engine. The first time you open a site, both engines load it, so the other one is ready if Servo fails. Addresses that look like one-time links are only loaded once.
- If something fails later, such as a video you click, the old picture stays until the other engine is ready. Cookies and the scroll position come along. Data a site keeps in local storage does not.
- Drift remembers per site what failed, and with which Servo version. After a Servo update it tries again. **View > Switch This Site's Engine** picks one yourself.
- Video and audio, developer tools, printing, find in page and uBlock Origin always use the Mac's engine.
- It uses more memory: about 100 MB for a simple page, more for a heavy one.

To update Servo: change its version in `servo/Cargo.toml` and `VERSION` in `src/servo.rs`, then see whether sites can be taken off the `AWAY` list in the same file. Servo runs as a separate program (`drift-servo`) in a macOS sandbox that keeps it from reading your files or starting programs. It makes up most of the app's 125 MB; build with `--no-servo` to leave it out.

## Ad blocking

uBlock Origin is built in and on for every profile. **Settings > Memory > Ads and trackers** turns it off.

- **macOS** uses uBlock Origin Lite (`assets/ublock-lite.zip`, the official Safari file, unchanged). WebKit does not let extensions hold back requests, which the full version needs. The shield next to the address opens its panel, for one site or all settings. Needs macOS 15.4 or newer; older systems use a short built-in list.
- **Windows** uses the full uBlock Origin (`extensions/ublock`). Copy the `extensions` folder next to `drift.exe`. Only extensions belong in that folder. WebView2 has no place for an extension's button, so it runs with its default settings. This has not been tried on a Windows PC. Chromium is dropping this kind of extension; if it refuses, the short built-in list still blocks.

To update them, replace the files with a newer release from [uBOL-home](https://github.com/uBlockOrigin/uBOL-home/releases) or [uBlock](https://github.com/gorhill/uBlock/releases). Both are by Raymond Hill and contributors, under the GPLv3; the license is inside each. Included now: Lite 2026.1228.1533 and uBlock Origin 1.78.2.

## Extensions

Open an extension on the [Chrome Web Store](https://chromewebstore.google.com) or [Firefox Add-ons](https://addons.mozilla.org) and press **Add** next to the address. Drift shows what it can do before adding it. **Settings > Extensions** also adds one from a file, and updates, turns off or removes them. Each profile has its own.

- macOS runs them with WebKit's own extension support (macOS 15.4 or newer), so some will only partly work. Holding back requests from a script, side panels and a few other features are missing. Drift says so before you add one.
- Pages shown by Servo have no extensions.
- Updates are not automatic. Press **Update** in the list.
- On Windows they have no button in the window. This has not been tried on a Windows PC.
- A small extension takes about 11 MB while it is on. Dark Reader took about 40 MB on a GitHub page.
- Tested with Dark Reader 4.9.138 from both stores, and with small extensions made for the purpose.

## Wallpapers

**Settings > Look > Wallpaper**, for each profile. Pick a built-in design, a picture from your computer, a link to one, or search Wikimedia's free pictures. It shows behind the tabs and in full on new tabs. Pictures are shrunk to at most 1920 pixels and only that copy is kept. A design adds roughly 10 MB of memory and a picture roughly 25 MB.

## Mods

**Settings > Mods** (Cmd/Ctrl+Shift+M) changes how Drift looks or adds features to it. A mod is a folder with a few CSS and JavaScript files, made in Drift or in your own editor. [MODS.md](MODS.md) explains how, and the same guide is in the app.

- Five come with Drift, to add or to learn from: Midnight, Paper, Reading time, Focus timer and Calm YouTube (`mods`).
- Each profile has its own list of mods that are on. The files are in the `mods` folder of Drift's data.
- Mods from other people arrive turned off. Drift says what they can do before you turn one on. A mod with features can do anything you can do in Drift, so only turn on ones you trust.
- **View > Turn Off All Mods** (Ctrl+Shift+Alt+M on Windows) also works when a mod has Drift's interface stuck.
- With no feature mods on, Drift's interface cannot fetch anything from the web except pictures and fonts.

## Memory

Only the tabs you can see are running. The last 4 tabs you left stay awake for a minute, so going back is instant. Then they sleep, and come back at the same scroll position. Tabs that are playing something or hold text you typed stay awake.

Measured on macOS, counting every process the browser uses:

| Open | uBlock Origin on | uBlock Origin off |
| --- | --- | --- |
| example.com | 111 MB | 80 MB |
| GitHub project | 268 MB | 230 MB |
| The same, with 199 more tabs asleep | 282 MB | 254 MB |
| YouTube search results | 719 MB | 656 MB |

The first start after an update to Drift or uBlock Origin prepares the filter lists, which takes several seconds of processor time and briefly up to about 1.4 GB. Later starts reuse them: about 1.7 seconds of processor time and 280 MB at the peak, which is then given back.

uBlock Origin Lite's "strict blocking" page, which warns before opening a blocked site, is off on macOS, as it is in Safari.

**Lighter pages** (**Settings > Memory**, macOS, on by default) makes the engine skip its last script compile stage. While scrolling through YouTube it was as smooth as without, and Drift used about 50 to 170 MB less. Turn it off for games. It relies on an engine setting Apple does not document, so a macOS update could make it stop working; pages would then use normal memory.

**The total** next to the settings button counts every process Drift uses. Click it to see what each tab takes. Activity Monitor lists these processes separately and cannot group them, because macOS runs web pages in processes of their own.

The page you are looking at decides most of this. A heavy page, such as a YouTube video, can use several hundred MB alone. Opening many tabs very quickly also causes a short peak: opening 200 in 10 seconds reached about 1.9 GB for a moment.

**Settings > Memory > Put hidden tabs to sleep** changes how long that takes. "Right away" uses the least memory.

## Features

- Vertical tabs, pinned tabs, colored tab folders (right-click a folder, then Color), renaming, drag to reorder
- Split view, side by side or stacked
- Glance: preview a link over the page
- Profiles with their own window, settings, logins, cookies, history and bookmarks, and a choice of profile when Drift opens
- Extensions from the Chrome and Firefox stores
- Site routing: always open a site in a chosen profile
- Boosts: dark mode, font, CSS, JavaScript and hidden elements for each site
- Command palette: addresses, open tabs, history, commands, and site search (type `youtube`, press Tab)
- Library: history, downloads, closed tabs, bookmarks
- Ad and tracker blocking, on by default
- Compact mode, media controls in the sidebar
- Mods: change the look of everything, or add your own features

### Frontend tools

Open them with Cmd/Ctrl+Shift+D, from the **Develop** menu on macOS, or by typing `measure` in the address palette.

- **Measure**: point at an element for its size, margin, padding, font, colors and contrast. Click it, then point at another element for the gap between them. Arrow keys move to the parent, child or neighbor. Click a value to copy it.
- **Outlines** and **Grid** (8 px, 4 px or 12 columns)
- **Check**: finds uneven gaps, elements that are too wide, low contrast, small buttons, images without alt text, and spacing off a 4 px grid. These are hints, not proof of a mistake.
- **Pick color**: copies the color of any pixel on the screen
- **Widths**: shows the page 390, 768, 1024 or any other number of pixels wide. This changes the size only, not the device a site thinks you have.

They stay open as you move between pages. **Inspect Page** (Cmd+Option+I) opens the full developer tools.

| Action | How |
| --- | --- |
| Open link in a background tab | Cmd/Ctrl+click or middle click |
| Glance | Shift+click, Escape closes it |
| Open link in split view | Option/Alt+click |
| New tab, address, reopen closed | Cmd/Ctrl+T, L, Shift+T |
| Frontend tools | Cmd/Ctrl+Shift+D |
| Library, Boost, compact mode | Cmd/Ctrl+Y, B, S |
| Hide elements on a page: start or stop | Cmd/Ctrl+Shift+H (Escape also stops) |
| Mods | Cmd/Ctrl+Shift+M |

## Build

Install Rust 1.92 or newer from <https://rustup.rs>. Servo also needs Python 3.10 or newer.

macOS 14 or newer, creates `dist/Drift.app`:

```sh
scripts/bundle-mac.sh
```

Add `--no-servo` for the small app that only uses the Mac's engine.

Windows 10 or 11 with the Visual Studio C++ build tools, creates `target\release\drift.exe`:

```sh
cargo build --release
```

The Windows version passes the compiler's checks but has not been run on a Windows computer yet.

## Downloading videos

Open a YouTube video, Short or Reel and press **Download** in the sidebar (or the toolbar, with tabs on top). It takes the best quality; the arrow beside it offers smaller sizes and audio only. On other posts that may hold a video, a small download button appears in the address bar. The first time, Drift offers to fetch the tools it needs (yt-dlp, Deno and ffmpeg) from their official GitHub releases, and checks each file's SHA-256. Only download videos you have the right to save.

## Letting Claude control it

1. In Drift, open Settings and turn on **Claude can control** for a profile.
2. Register it with Claude Code:

```sh
claude mcp add drift -- "/path/to/Drift.app/Contents/MacOS/drift" --mcp
```

Claude can then list and open tabs, read pages, click, type, scroll and download videos in that profile. Drift refuses to let it fill in passwords, one-time codes or card numbers, open local files, or touch other profiles.

## Limits

- On Windows, a sleeping tab loses its back and forward history, and changes to ad blocking apply after a restart.
- No sync or DRM guarantees.
- Data is kept in your user folder. `--data-dir <folder>` uses a different one.
- `--background` starts Drift behind your other windows without taking focus. Useful for tests.

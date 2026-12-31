# How mods work

A mod changes how Drift looks or adds something new to it. It is a folder with small text files in it. Nothing needs to be built or installed.

Make one in **Settings > Mods > Make a mod**. You can also open the mods folder and use your own editor. Drift reads the files again when you come back to its window.

## The files

Every mod has a `mod.json`. All the others are optional.

- `mod.json`: name, description, and the sites its page files work on
- `interface.css`: how Drift itself looks
- `interface.js`: new features in Drift
- `page.css`: how websites look
- `page.js`: new features on websites

```
{
  "name": "My mod",
  "about": "What it does",
  "author": "You",
  "version": "1.0",
  "sites": ["youtube.com"]
}
```

`sites` is only for the two page files. A site includes everything under it, so `google.com` covers `maps.google.com`. Use `"*"` for every site.

## Change how Drift looks

Drift's colors come from a few variables. Set them in `interface.css`:

```
:root {
  --accent: #8b9dff !important;
  --bg: #0d1022;
  --stage: #141831;
  --ink: #e6e9ff;
}
```

- `--accent`: highlights. It needs `!important`, because the profile's color sets it too.
- `--bg`: the window. Use a plain color here, not a gradient.
- `--stage`: Settings, menus and the address box
- `--bar`: the toolbar, with tabs on top
- `--ink`, `--soft`, `--faint`: text, from strong to weak
- `--hover`, `--raised`: a row under the pointer, and the open tab
- `--line`, `--lift`: thin lines and shadows

Parts you can style:

- `#side`: the sidebar, or everything above the page with tabs on top
- `#url`, `#host`: the address
- `#tabs`, `#pins`, `.tab`, `.tab.active`, `.tab.asleep`: tabs
- `#foot`, `#modbar`: the bottom row, and the row with buttons from mods
- `.icon`, `.btn`, `.menu`, `#palette`, `#stage`: buttons, menus, the address box and pages like Settings

`body` has the class `top` with tabs on top, `compact` with a hidden sidebar, and `macos` or `windows`.

Put a picture or font in the mod's folder and use it with `url(./picture.png)`.

## Add features to Drift

`interface.js` gets an object called `drift`:

```
drift.button({
  title: "Copy as Markdown",
  text: "MD",
  onClick() {
    navigator.clipboard.writeText(`[${drift.tab.title}](${drift.tab.url})`);
    drift.toast("Copied");
  },
});
```

What is open:

- `drift.tabs`: all tabs, each with `id`, `title`, `url`, `active`, `pinned`, `awake` and `loading`
- `drift.tab`: the open tab, or `null`
- `drift.profile`: `id`, `name` and `color`

Doing things:

- `drift.open(url)`: opens a new tab. `drift.open(url, { here: true })` uses the open one.
- `drift.activate(id)`, `drift.close(id)`: go to a tab, or close it
- `drift.run("reload")`: runs one of Drift's own commands, such as `back`, `forward`, `reload`, `new-tab`, `duplicate`, `compact`, `layout`, `find`, `settings` or `zap`
- `drift.inPage(function, ...values)`: runs a function inside the open page and gives back a promise of its answer. The function cannot see your other variables, so pass what it needs. It has to answer right away.

Adding to Drift:

- `drift.button({ title, icon, text, where, onClick })`: a button. `where` is `"bottom"` or `"address"`. `icon` is the path of a 16 by 16 SVG. You get the button back, to change later.
- `drift.command(title, function)`: something to find and run in the address box
- `drift.key("mod+shift+k", function)`: a shortcut. `mod` is Cmd on a Mac and Ctrl on Windows. Drift's own shortcuts come first.
- `drift.tabMenu(title, function)`: an entry when right-clicking a tab. The function gets the tab.
- `drift.page(title, function)`: a page like Settings. The function returns what is on it. You get back a function that opens it.
- `drift.menu(event, [["Name", function], "-", ...])`: a menu where you clicked
- `drift.toast(text)`: a short message
- `drift.el(tag, properties, ...children)`: makes an element

When things happen:

- `drift.on("tab", function)`: another tab or address
- `drift.on("loaded", function)`: the open page finished loading
- `drift.on("change", function)`: anything changed

Remembering things:

- `drift.save(name, value)` and `drift.load(name, otherwise)`

You can use `fetch` for `https` addresses that allow it, `await` anywhere, and everything else a web page can do. The names above will keep working. Drift's own elements may change with an update.

## Change websites

`page.css` and `page.js` work like the CSS and JavaScript in a boost, but on as many sites as you like. `page.css` changes open pages when you save. `page.js` runs once a page has loaded, so reload to see a change.

## Share a mod

**Share** packs it as a zip in your downloads folder. Others add it with **From a file**. What a mod saved with `drift.save` is not in it.

Mods can do a lot. One with `interface.js` can do anything you can do in Drift, and one with `page.js` can read what you type on its sites. Only turn on mods from people you trust.

## When something goes wrong

A mistake in a mod shows next to it in **Settings > Mods**. If you cannot get there, choose **View > Turn Off All Mods** on a Mac, or press Ctrl+Shift+Alt+M on Windows. If Drift got stuck on a mod while opening, it leaves that profile's features off the next time.

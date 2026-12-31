// The frontend tools: measure spacing, show outlines and grids, look for
// layout mistakes, and pick colors. Everything is drawn in a closed shadow
// root, with styles set from script so that strict sites allow it too.
(() => {
  if (window.__driftTools) return;
  const post = (s) => window.ipc.postMessage("tools:" + s);
  const UI = "font:12px/1.4 -apple-system,'Segoe UI',system-ui,sans-serif;color:#eceef2;letter-spacing:normal;text-align:left;";
  const PANEL = UI + "position:fixed;box-sizing:border-box;background:#1d1f25;border:1px solid #3b3f4a;border-radius:10px;box-shadow:0 6px 24px #0007;pointer-events:auto;";
  const make = (tag, css, ...kids) => { const e = document.createElement(tag); e.style.cssText = css; e.append(...kids); return e; };
  const host = make("div", "all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;z-index:2147483647!important;outline:none!important");
  const root = host.attachShadow({ mode: "closed" });
  const grid = make("div", "position:fixed;inset:0;pointer-events:none"), ink = make("div", "position:fixed;inset:0;pointer-events:none;overflow:hidden");
  const card = make("div", PANEL + "display:none;padding:8px 10px;max-width:300px"), list = make("div", PANEL + "display:none;right:12px;bottom:64px;width:320px;max-width:calc(100% - 24px);max-height:55%;overflow:auto;padding:6px");
  const bar = make("div", PANEL + "left:50%;bottom:12px;transform:translateX(-50%);display:flex;flex-wrap:wrap;justify-content:center;align-items:center;gap:4px;padding:5px;max-width:calc(100% - 16px);width:max-content");
  const toast = make("div", PANEL + "display:none;left:50%;bottom:64px;transform:translateX(-50%);padding:6px 12px;align-items:center;gap:8px;pointer-events:none;white-space:nowrap");
  root.append(grid, ink, list, card, toast, bar);

  // ---- numbers and colors ----
  const n = (v) => parseFloat(v) || 0, px = (v) => String(Math.round(v * 10) / 10);
  const sides = (s, name, end = "") => ["Top", "Right", "Bottom", "Left"].map((d) => n(s[name + d + end]));
  const short = ([t, r, b, l]) => (t === r && r === b && b === l ? [t] : t === b && r === l ? [t, r] : [t, r, b, l]).map(px).join(" ");
  let brush;
  const rgba = (c) => {
    const m = /^rgba?\(([\d.]+), ([\d.]+), ([\d.]+)(?:, ([\d.]+))?\)$/.exec(c);
    if (m) return [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]];
    brush ??= Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true });
    brush.clearRect(0, 0, 1, 1); brush.fillStyle = "transparent"; brush.fillStyle = c; brush.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = brush.getImageData(0, 0, 1, 1).data; return [r, g, b, a / 255];
  };
  const hex = ([r, g, b, a = 1]) => "#" + [r, g, b, ...(a < 1 ? [a * 255] : [])].map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat(1);
  // The color behind an element, or null where a picture makes that a guess.
  const behind = (e) => {
    const layers = [];
    for (; e; e = e.parentElement ?? e.getRootNode().host) {
      const s = getComputedStyle(e);
      if (s.backgroundImage !== "none") return null;
      const c = rgba(s.backgroundColor);
      if (c[3] > 0) layers.push(c);
      if (c[3] >= 1) break;
    }
    return layers.reduceRight((u, t) => over(t, u), [255, 255, 255, 1]);
  };
  const light = (c) => { const [r, g, b] = c.map((v) => ((v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const contrast = (a, b) => { const [x, y] = [light(a), light(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const enough = (s) => (n(s.fontSize) >= 24 || (n(s.fontSize) >= 18.66 && +s.fontWeight >= 700) ? 3 : 4.5);
  const hsl = ([r, g, b]) => {
    [r, g, b] = [r / 255, g / 255, b / 255];
    const hi = Math.max(r, g, b), lo = Math.min(r, g, b), d = hi - lo, l = (hi + lo) / 2;
    const h = d && (hi === r ? ((g - b) / d + 6) % 6 : hi === g ? (b - r) / d + 2 : (r - g) / d + 4) * 60;
    return `hsl(${Math.round(h)} ${Math.round(d && (d / (1 - Math.abs(2 * l - 1))) * 100)}% ${Math.round(l * 100)}%)`;
  };
  const name = (e) => {
    const c = [...e.classList], t = e.localName + (e.id ? "#" + e.id : "") + c.slice(0, 2).map((x) => "." + x).join("");
    return (t.length > 44 ? t.slice(0, 43) + "…" : t) + (c.length > 2 ? ` +${c.length - 2}` : "");
  };
  const visible = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };

  // ---- measuring ----
  const modes = new Set();
  let at = null, held = null, gaps = {};
  const box = (x, y, w, h, css) => ink.append(make("div", `position:absolute;box-sizing:border-box;left:${x}px;top:${y}px;width:${Math.max(w, 0)}px;height:${Math.max(h, 0)}px;${css}`));
  const tag = (x, y, text, color) => ink.append(make("div", `position:absolute;left:${Math.min(Math.max(x, 12), innerWidth - 12)}px;top:${Math.min(Math.max(y, 8), innerHeight - 8)}px;transform:translate(-50%,-50%);font:600 10px/14px -apple-system,'Segoe UI',system-ui,sans-serif;color:#fff;background:${color};border-radius:3px;padding:0 4px;white-space:nowrap`, text));
  const model = (e) => {
    const r = e.getBoundingClientRect(), s = getComputedStyle(e), m = sides(s, "margin"), b = sides(s, "border", "Width"), p = sides(s, "padding");
    const [mt, mr, mb, ml] = m.map((v) => Math.max(v, 0)), [bt, br, bb, bl] = b, [pt, pr, pb, pl] = p;
    box(r.x - ml, r.y - mt, r.width + ml + mr, r.height + mt + mb, `border:solid #f59e4299;border-width:${mt}px ${mr}px ${mb}px ${ml}px`);
    box(r.x + bl, r.y + bt, r.width - bl - br, r.height - bt - bb, `border:solid #58b36c88;border-width:${pt}px ${pr}px ${pb}px ${pl}px`);
    box(r.x + bl + pl, r.y + bt + pt, r.width - bl - br - pl - pr, r.height - bt - bb - pt - pb, "background:#4b8df844");
    const cx = r.x + r.width / 2, cy = r.y + r.height / 2;
    [[cx, r.y - mt / 2], [r.right + mr / 2, cy], [cx, r.bottom + mb / 2], [r.x - ml / 2, cy]].forEach(([x, y], i) => m[i] && tag(x, y, px(m[i]), "#c46f12"));
    [[cx, r.y + bt + pt / 2], [r.right - br - pr / 2, cy], [cx, r.bottom - bb - pb / 2], [r.x + bl + pl / 2, cy]].forEach(([x, y], i) => p[i] && tag(x, y, px(p[i]), "#2f8545"));
  };
  const edges = (r, color, lines) => {
    box(r.x, r.y, r.width, r.height, `border:1px solid ${color}`);
    if (!lines) return;
    for (const y of [r.y, r.bottom]) box(0, y - 0.5, innerWidth, 1, `border-top:1px dashed ${color}77`);
    for (const x of [r.x, r.right]) box(x - 0.5, 0, 1, innerHeight, `border-left:1px dashed ${color}77`);
  };
  const line = (side, x1, y1, x2, y2) => {
    const d = Math.abs(x2 - x1) + Math.abs(y2 - y1);
    gaps[side] = Math.round(d * 10) / 10;
    if (d < 0.5) return;
    box(Math.min(x1, x2), Math.min(y1, y2), Math.max(Math.abs(x2 - x1), 1), Math.max(Math.abs(y2 - y1), 1), "background:#ec3b83");
    tag((x1 + x2) / 2, (y1 + y2) / 2, px(d), "#ec3b83");
  };
  const between = (a, b) => {
    const holds = (o, i) => o.x <= i.x + 0.5 && o.y <= i.y + 0.5 && o.right >= i.right - 0.5 && o.bottom >= i.bottom - 0.5;
    if (holds(a, b) || holds(b, a)) {
      const [o, i] = holds(a, b) ? [a, b] : [b, a], x = i.x + i.width / 2, y = i.y + i.height / 2;
      line("top", x, o.y, x, i.y); line("right", i.right, y, o.right, y); line("bottom", x, i.bottom, x, o.bottom); line("left", o.x, y, i.x, y);
      return;
    }
    // Along the middle of what they share, or else of the first one.
    const mid = (s1, e1, s2, e2) => { const s = Math.max(s1, s2), e = Math.min(e1, e2); return e > s ? (s + e) / 2 : (s1 + e1) / 2; };
    const x = mid(a.x, a.right, b.x, b.right), y = mid(a.y, a.bottom, b.y, b.bottom);
    if (b.x >= a.right) line("right", a.right, y, b.x, y); else if (a.x >= b.right) line("left", b.right, y, a.x, y);
    if (b.y >= a.bottom) line("bottom", x, a.bottom, x, b.y); else if (a.y >= b.bottom) line("top", x, b.bottom, x, a.y);
  };
  const row = (k, v, swatch) => {
    const text = make("span", "flex:1;overflow-wrap:anywhere", v), r = make("div", "display:flex;gap:8px;align-items:center;cursor:copy", make("span", "width:66px;flex:none;color:#9aa1b0", k));
    if (swatch) r.append(make("i", `width:11px;height:11px;flex:none;border-radius:3px;border:1px solid #fff5;box-sizing:border-box;background:${swatch}`));
    r.append(text); r.onclick = () => copy(v); return r;
  };
  const about = (e) => {
    const s = getComputedStyle(e), r = e.getBoundingClientRect(), rows = [row("Size", `${px(r.width)} × ${px(r.height)}`)];
    const add = (k, v, w) => rows.push(row(k, v, w)), m = sides(s, "margin"), p = sides(s, "padding");
    if (m.some(Boolean)) add("Margin", short(m));
    if (p.some(Boolean)) add("Padding", short(p));
    if (/flex|grid/.test(s.display) && (n(s.rowGap) || n(s.columnGap))) add("Gap", s.rowGap === s.columnGap ? px(n(s.rowGap)) : `${px(n(s.rowGap))} ${px(n(s.columnGap))}`);
    if (n(s.borderTopLeftRadius)) add("Radius", s.borderTopLeftRadius);
    const back = behind(e), own = rgba(s.backgroundColor);
    if (own[3] > 0) add("Background", hex(own), hex(own));
    if (words(e)) {
      add("Font", `${s.fontSize} / ${s.lineHeight} · ${s.fontWeight} · ${s.fontFamily.split(",")[0].replace(/["']/g, "")}`);
      const c = rgba(s.color); add("Color", hex(c), hex(c));
      if (back) { const k = contrast(over(c, back), back); add("Contrast", `${Math.floor(k * 100) / 100} ${k >= enough(s) ? "✓" : "too low"}`); }
    }
    card.replaceChildren(make("div", "font-weight:600;margin-bottom:4px;overflow-wrap:anywhere", name(e)), ...rows, ...(held === e ? [make("div", "color:#9aa1b0;margin-top:5px", "Point at another element to measure the gap. Click a value to copy it. Arrow keys move, Esc lets go.")] : []));
    card.style.display = "block"; card.style.pointerEvents = held ? "auto" : "none";
    const c = card.getBoundingClientRect();
    let x = Math.max(8, Math.min(r.x, innerWidth - c.width - 8));
    let y = r.bottom + 10 + c.height < innerHeight - 60 ? r.bottom + 10 : r.y - c.height - 10 > 8 ? r.y - c.height - 10 : 8;
    // Held, it goes to the far corner, off the neighbors you want to measure to.
    if (held) {
      x = r.x + r.width / 2 > innerWidth / 2 ? 12 : innerWidth - c.width - 12;
      y = r.y + r.height / 2 > innerHeight / 2 ? 12 : Math.max(12, innerHeight - c.height - 64);
      // The list of findings has the lower right corner.
      if (list.style.display === "block") { x = 12; if (c.width + list.offsetWidth + 36 > innerWidth || r.y + r.height / 2 >= innerHeight / 2 - 1) y = 12; }
    }
    card.style.left = x + "px"; card.style.top = y + "px";
  };
  const words = (e) => [...e.childNodes].some((c) => c.nodeType === 3 && c.data.trim());
  const draw = () => {
    ink.replaceChildren(); gaps = {};
    if (held && !held.isConnected) held = null;
    if (at && !at.isConnected) at = null;
    const main = held ?? (modes.has("measure") ? at : null);
    if (!main) { card.style.display = "none"; return; }
    const other = held && at && at !== held && modes.has("measure") ? at : null;
    if (!other) model(main);
    edges(main.getBoundingClientRect(), "#2f7bf6", !other);
    if (other) { edges(other.getBoundingClientRect(), "#ec3b83"); between(main.getBoundingClientRect(), other.getBoundingClientRect()); }
    about(main);
  };
  let due = 0;
  const later = () => { due ||= requestAnimationFrame(() => { due = 0; draw(); lines(); size(); }); };

  // ---- outlines and grids ----
  let sheet;
  const outlines = (on) => {
    const css = on ? "*{outline:1px solid #e5484d88!important;outline-offset:-1px!important}* *{outline-color:#2f7bf688!important}* * * *{outline-color:#30a46c99!important}* * * * *{outline-color:#8e4ec688!important}* * * * * *{outline-color:#f5a52499!important}* * * * * * *{outline-color:#ec3b8388!important}" : "";
    if (!sheet && !on) return;
    try {
      sheet ??= new CSSStyleSheet(); sheet.replaceSync(css);
      if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    } catch { if (!sheet?.isConnected) document.head.append(sheet = document.createElement("style")); sheet.textContent = css; }
  };
  const lines = () => {
    const step = modes.has("grid8") ? 8 : modes.has("grid4") ? 4 : 0;
    grid.replaceChildren();
    grid.style.backgroundImage = step ? "linear-gradient(to right,#e5484d44 1px,transparent 1px),linear-gradient(to bottom,#e5484d44 1px,transparent 1px)" : "none";
    if (step) { grid.style.backgroundSize = `${step}px ${step}px`; grid.style.backgroundPosition = `${-scrollX % step}px ${-scrollY % step}px`; }
    if (modes.has("columns")) grid.append(make("div", "position:absolute;top:0;bottom:0;left:50%;transform:translateX(-50%);width:min(1200px,calc(100% - 48px));display:flex;gap:24px", ...Array.from({ length: 12 }, () => make("div", "flex:1;background:#e5484d22;border:solid #e5484d55;border-width:0 1px"))));
  };

  // ---- looking for mistakes ----
  const check = () => {
    const found = [], group = new Map(), wide = document.documentElement.clientWidth;
    const add = (kind, text, e) => { const k = kind + text; if (group.has(k)) return void group.get(k).els.push(e); const f = { kind, text, els: [e] }; group.set(k, f); found.push(f); };
    const clipped = (e) => { for (let p = e.parentElement; p && p !== document.body && p !== document.documentElement; p = p.parentElement) if (getComputedStyle(p).overflowX !== "visible") return true; return false; };
    const scrolls = document.documentElement.scrollWidth > wide + 1, out = new Set();
    for (const e of [...document.body.querySelectorAll("*")].slice(0, 5000)) {
      if (e === host || e.ownerSVGElement || !visible(e)) continue;
      const s = getComputedStyle(e), r = e.getBoundingClientRect();
      if (s.visibility !== "visible") continue;
      if (scrolls && r.right + scrollX > wide + 1 && !out.has(e.parentElement) && !clipped(e)) add("Too wide", `Sticks out ${px(r.right + scrollX - wide)} px on the right`, e);
      if (r.right + scrollX > wide + 1) out.add(e);
      const kids = [...e.children].filter((c) => visible(c) && /static|relative/.test(getComputedStyle(c).position) && getComputedStyle(c).float === "none");
      if (kids.length > 2 && kids.every((c) => c.localName === kids[0].localName)) {
        const b = kids.map((c) => c.getBoundingClientRect()), pairs = b.slice(1).map((c, i) => [b[i], c]);
        const g = pairs.every(([p, q]) => q.y >= p.bottom - 1) ? pairs.map(([p, q]) => q.y - p.bottom) : pairs.every(([p, q]) => q.x >= p.right - 1 && q.y < p.bottom) ? pairs.map(([p, q]) => q.x - p.right) : [];
        const count = new Map(); g.forEach((v) => count.set(Math.round(v), (count.get(Math.round(v)) || 0) + 1));
        const [usual, times] = [...count].sort((x, y) => y[1] - x[1])[0] ?? [0, 0];
        if (times > 1 && times >= g.length / 2) g.forEach((v, i) => { const d = Math.abs(v - usual); if (d >= 1 && d <= 12) add("Uneven gap", `${px(v)} px before this, ${usual} px between the others`, kids[i + 1]); });
      }
      const flow = /flex|grid/.test(s.display) ? [n(s.rowGap), n(s.columnGap)] : [];
      for (const v of new Set([n(s.marginTop), n(s.marginBottom), ...sides(s, "padding"), ...flow])) if (v > 3 && Number.isInteger(v) && v % 4) add("Off the 4 px grid", `${v} px`, e);
      if (words(e) && !e.disabled) {
        const back = behind(e);
        if (back) { const c = over(rgba(s.color), back), k = contrast(c, back); if (k < enough(s)) add("Low contrast", `${hex(c)} on ${hex(back)} is ${Math.floor(k * 10) / 10}, needs ${enough(s)}`, e); }
      }
      if (e.matches("a[href],button,select,input:not([type=hidden]),[role=button]") && s.display !== "inline" && Math.min(r.width, r.height) < 24) add("Small to tap", "Under 24 px", e);
      if (e.localName === "img" && !e.hasAttribute("alt")) add("Image without alt text", "", e);
    }
    const order = ["Too wide", "Uneven gap", "Low contrast", "Small to tap", "Image without alt text", "Off the 4 px grid"];
    return found.sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind) || b.els.length - a.els.length);
  };
  const report = () => {
    const found = check(), top = make("div", "display:flex;justify-content:space-between;align-items:center;padding:2px 6px 6px;font-weight:600", found.length ? `${found.length} thing${found.length > 1 ? "s" : ""} to look at` : "Nothing found");
    top.append(button("Close", () => { list.style.display = "none"; press(); }));
    list.replaceChildren(top, ...found.slice(0, 60).map((f) => {
      let i = -1;
      const r = make("div", "padding:5px 6px;border-radius:6px;cursor:pointer", make("div", "font-weight:600", f.kind + (f.els.length > 1 ? ` · ${f.els.length} places` : "")), make("div", "color:#b3b9c6;overflow-wrap:anywhere", [f.text, f.els.length < 2 && name(f.els[0])].filter(Boolean).join(" · ")));
      r.onmouseenter = () => { r.style.background = "#2d3039"; }; r.onmouseleave = () => { r.style.background = "none"; };
      r.onclick = () => { i = (i + 1) % f.els.length; held = f.els[i]; at = null; held.scrollIntoView({ block: "center" }); later(); };
      return r;
    }), ...(found.length > 60 ? [make("div", "padding:5px 6px;color:#9aa1b0", `And ${found.length - 60} more`)] : []));
    list.style.display = "block"; press();
    return found;
  };

  // ---- the bar ----
  const button = (text, run, title = "") => {
    const b = make("button", UI + "all:unset;box-sizing:border-box;font:12px/1.4 -apple-system,'Segoe UI',system-ui,sans-serif;color:#eceef2;padding:4px 9px;border-radius:6px;cursor:pointer;white-space:nowrap", text);
    b.title = title; b.onclick = run; return b;
  };
  let clear = 0;
  const say = (text, swatch) => {
    toast.replaceChildren(...(swatch ? [make("i", `width:14px;height:14px;border-radius:4px;border:1px solid #fff5;background:${swatch}`)] : []), text);
    toast.style.display = "flex"; clearTimeout(clear); clear = setTimeout(() => { toast.style.display = "none"; }, swatch ? 5000 : 1600);
  };
  const copy = (text) => { post("copy:" + text); say(`Copied ${text}`); };
  const color = (h) => { const c = [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16)); say(`Copied ${h} · rgb(${c.join(" ")}) · ${hsl(c)}`, h); };
  const pick = () => (window.EyeDropper ? new window.EyeDropper().open().then((r) => { post("copy:" + r.sRGBHex); color(r.sRGBHex); }, () => {}) : post("pick"));
  const GRIDS = ["", "grid8", "grid4", "columns"], GRID = { "": "Grid", grid8: "Grid 8", grid4: "Grid 4", columns: "12 columns" };
  const now = () => GRIDS.find((g) => g && modes.has(g)) ?? "";
  const change = () => { window.__driftMeasuring = modes.has("measure"); press(); later(); outlines(modes.has("outlines")); post("modes:" + [...modes].join()); };
  const flip = (m) => () => { modes.delete(m) || modes.add(m); if (m === "measure") held = at = null; change(); };
  const keys = {
    measure: button("Measure", flip("measure"), "Point at an element to see its spacing. Click it, then point at another for the gap."),
    outlines: button("Outlines", flip("outlines"), "Draw a line around every element"),
    grid: button("Grid", () => { const g = now(), next = GRIDS[(GRIDS.indexOf(g) + 1) % GRIDS.length]; modes.delete(g); if (next) modes.add(next); change(); }, "8 px grid, 4 px grid, 12 columns, off"),
    check: button("Check", () => { if (list.style.display === "block") { list.style.display = "none"; press(); } else report(); }, "Look for uneven gaps, overflow, low contrast and more"),
    color: button("Pick color", pick, "Copy the color of any pixel on the screen"),
  };
  let width = 0;
  const widths = [[0, "Full"], [390, "390"], [768, "768"], [1024, "1024"]].map(([w, t]) => Object.assign(button(t, () => post("width:" + w), w ? `Show the page ${w} px wide` : "Use the whole window"), { w }));
  const own = make("input", UI + "all:unset;box-sizing:border-box;font:12px/1.4 -apple-system,'Segoe UI',system-ui,sans-serif;color:#eceef2;width:52px;padding:3px 6px;border:1px solid #3b3f4a;border-radius:6px");
  own.placeholder = "Width"; own.inputMode = "numeric";
  own.onkeydown = (e) => { if (e.key === "Enter" && +own.value >= 200) post("width:" + Math.round(+own.value)); };
  const label = make("span", "color:#9aa1b0;padding:0 6px;white-space:nowrap;font-variant-numeric:tabular-nums");
  const size = () => { label.textContent = `${innerWidth} × ${innerHeight}`; };
  const rule = () => make("i", "width:1px;height:16px;background:#3b3f4a");
  const press = () => {
    const on = (b, yes) => { b.style.background = yes ? "#2f6fe0" : "none"; };
    on(keys.measure, modes.has("measure")); on(keys.outlines, modes.has("outlines")); on(keys.grid, now()); on(keys.check, list.style.display === "block");
    keys.grid.textContent = GRID[now()]; widths.forEach((b) => on(b, b.w === width));
  };
  bar.append(...Object.values(keys), rule(), ...widths, own, label, rule(), button("✕", () => post("close"), "Close the tools"));

  // ---- the page's own input ----
  const mine = (e) => e.target === host;
  const eat = (e) => { if (modes.has("measure") && !mine(e)) { e.preventDefault(); e.stopImmediatePropagation(); return true; } return false; };
  const on = {
    mousemove: (e) => { if (!modes.has("measure")) return; const t = mine(e) ? null : e.composedPath()[0]; if (t !== at && (t === null || t.nodeType === 1)) { at = t; later(); } },
    click: (e) => { if (!eat(e)) return; const t = e.composedPath()[0]; at = t; held = held === t ? null : t; later(); },
    keydown: (e) => {
      if (mine(e) || !(held || modes.has("measure"))) return;
      const near = (step) => { let t = held; do t = step(t); while (t && (t === host || !visible(t))); return t; };
      const to = held && { ArrowUp: () => held.parentElement, ArrowDown: () => { const c = held.firstElementChild; return c && !visible(c) ? near(() => null) : c; }, ArrowLeft: () => near((t) => t.previousElementSibling), ArrowRight: () => near((t) => t.nextElementSibling) }[e.key];
      if (to) { held = to() ?? held; at = null; }
      else if (e.key === "Escape") { if (held) held = null; else return void (e.preventDefault(), post("close")); }
      else return;
      e.preventDefault(); e.stopImmediatePropagation(); later();
    },
    scroll: later, resize: later,
  };
  for (const t of ["mousedown", "mouseup", "pointerdown", "pointerup", "dblclick", "auxclick", "contextmenu"]) on[t] = eat;
  for (const t of ["click", "mousedown", "mouseup", "pointerdown", "pointerup", "keydown", "keyup", "keypress", "input"]) host.addEventListener(t, (e) => e.stopPropagation());
  for (const [t, f] of Object.entries(on)) addEventListener(t, f, true);
  document.documentElement.append(host);

  window.__driftTools = {
    // Called by the browser: which tools are on, and how wide the page is held.
    set(list, w) { modes.clear(); list.split(",").filter(Boolean).forEach((m) => modes.add(m)); window.__driftMeasuring = modes.has("measure"); width = w; outlines(modes.has("outlines")); press(); later(); },
    report: () => report().map((f) => `${f.kind}: ${f.text} (${f.els.length})`),
    pick, color,
    state: () => ({ held: held && name(held), at: at && name(at), gaps, card: card.style.display === "block" ? card.innerText : "", modes: [...modes], width, bar: bar.getBoundingClientRect().toJSON() }),
    close() {
      for (const [t, f] of Object.entries(on)) removeEventListener(t, f, true);
      cancelAnimationFrame(due); outlines(false); host.remove(); delete window.__driftTools; delete window.__driftMeasuring;
    },
  };
})()

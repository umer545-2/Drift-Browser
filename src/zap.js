// Point at something and click to hide it. Escape or Done ends.
(() => {
  if (window.__driftZap) return;
  // A clear sheet over the whole page takes every press, so buttons, links,
  // menus and frames below it cannot react. It also makes it possible to pick
  // switched-off buttons, which get no clicks of their own.
  const sheet = document.createElement("drift-zap");
  sheet.style.cssText = "all:initial!important;display:block!important;position:fixed!important;inset:0!important;width:100vw!important;height:100vh!important;max-width:none!important;max-height:none!important;margin:0!important;padding:0!important;border:0!important;background:transparent!important;overflow:hidden!important;cursor:crosshair!important;z-index:2147483647!important;touch-action:pan-x pan-y!important";
  const root = sheet.attachShadow({ mode: "closed" });
  const make = (tag, css, text = "") => { const e = document.createElement(tag); e.style.cssText = css; e.textContent = text; root.append(e); return e; };
  const box = make("div", "position:absolute;display:none;box-sizing:border-box;pointer-events:none;border:2px solid #e4572e;background:#e4572e33;border-radius:6px");
  const bar = make("div", "position:absolute;left:50%;bottom:20px;transform:translateX(-50%);display:flex;align-items:center;gap:14px;padding:7px 7px 7px 16px;border-radius:12px;background:#201f1e;color:#edeae6;font:13px/1.4 system-ui,sans-serif;white-space:nowrap;box-shadow:0 8px 30px #0000005c,0 0 0 1px #ffffff26;cursor:default;user-select:none;-webkit-user-select:none");
  const said = document.createElement("span"), done = document.createElement("button");
  said.textContent = "Click anything to hide it";
  done.textContent = "Done (Esc)";
  done.style.cssText = "all:unset;padding:5px 12px;border-radius:8px;background:#e4572e;color:#fff;font-weight:600;cursor:pointer";
  bar.append(said, done);

  let at = null, x = -1, y = -1, count = 0;
  const path = (e) => {
    const parts = [];
    for (; e && e !== document.documentElement; e = e.parentElement) {
      if (e === document.body) { parts.unshift("body"); break; }
      if (e.id && document.querySelectorAll("#" + CSS.escape(e.id)).length === 1) { parts.unshift("#" + CSS.escape(e.id)); break; }
      const same = [...(e.parentElement?.children || [])].filter((s) => s.tagName === e.tagName);
      parts.unshift(CSS.escape(e.localName) + (same.length > 1 ? `:nth-of-type(${same.indexOf(e) + 1})` : ""));
    }
    return parts.join(" > ");
  };
  const find = () => {
    const below = x < 0 ? null : document.elementsFromPoint(x, y).find((e) => e !== sheet);
    // The whole button, not the icon or word inside it.
    at = below?.closest("button, [role=button], [role=menuitem], [role=tab], summary, select") ?? below?.closest("svg") ?? below;
    if (at === document.body || at === document.documentElement) at = null;
    box.style.display = at ? "block" : "none";
    if (!at) return;
    const r = at.getBoundingClientRect();
    Object.assign(box.style, { left: r.x + "px", top: r.y + "px", width: r.width + "px", height: r.height + "px" });
  };
  const onBar = (e) => { const r = bar.getBoundingClientRect(); return e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom; };
  const onDone = (e) => { const r = done.getBoundingClientRect(); return e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom; };
  const move = (e) => {
    e.stopImmediatePropagation();
    if (onBar(e)) { x = -1; box.style.display = "none"; at = null; return; }
    [x, y] = [e.clientX, e.clientY]; find();
  };
  const scrolled = () => requestAnimationFrame(find);
  // The sheet passes scrolling on to the page, but not to a list inside it.
  const wheel = (e) => {
    e.stopImmediatePropagation();
    for (let n = at; n && n !== document.body && n !== document.documentElement; n = n.parentElement) {
      const s = getComputedStyle(n), can = (o, full, seen) => /auto|scroll/.test(o) && full > seen;
      if (!can(s.overflowY, n.scrollHeight, n.clientHeight) && !can(s.overflowX, n.scrollWidth, n.clientWidth)) continue;
      const [l, t] = [n.scrollLeft, n.scrollTop];
      n.scrollBy({ left: e.deltaX, top: e.deltaY, behavior: "instant" });
      if (n.scrollLeft !== l || n.scrollTop !== t) return e.preventDefault();
    }
  };
  const post = window.ipc.postMessage.bind(window.ipc);
  const end = () => {
    removeEventListener("pointermove", move, true); removeEventListener("mousemove", move, true);
    removeEventListener("wheel", wheel, true); removeEventListener("scroll", scrolled, true);
    sheet.remove(); delete window.__driftZap; delete window.__driftGate;
    post("zap:!end");
  };
  // page.js hands every press and key over before the page hears of it.
  window.__driftGate = (e) => {
    if (e.type.startsWith("key")) {
      if (e.type === "keydown" && e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); return end(); }
      if (e.key !== "Enter" && e.key !== " " && e.key !== "Escape") return;
    }
    e.preventDefault(); e.stopImmediatePropagation();
    if (e.type !== "click" || !e.isTrusted) return;
    if (onDone(e)) return end();
    if (onBar(e)) return;
    [x, y] = [e.clientX, e.clientY]; find();
    const p = at && path(at);
    if (!p) return;
    if (p.length >= 1500) { said.textContent = "That one cannot be hidden"; return; }
    post("zap:" + p);
    said.textContent = `${++count} hidden. Click more, or stop`;
    setTimeout(find, 60);
  };
  window.__driftZap = end;
  addEventListener("pointermove", move, true); addEventListener("mousemove", move, true);
  addEventListener("wheel", wheel, { capture: true, passive: false }); addEventListener("scroll", scrolled, true);
  // An open dialog switches off everything outside it, so go inside.
  ([...document.querySelectorAll("dialog:modal")].at(-1) ?? document.documentElement).append(sheet);
  try { sheet.popover = "manual"; sheet.showPopover(); } catch {}
})()

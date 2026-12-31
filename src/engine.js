// Runs before a page in Servo. Fills small gaps, and tells the browser the
// moment a page needs something Servo cannot do yet, so that the system's
// engine can take over. It is checked while the page arrives, not afterwards.
(() => {
  const log = console.debug.bind(console);
  const say = (s) => log("drift\u0001" + s);
  Object.defineProperty(window, "ipc", { value: { postMessage: (s) => say(String(s)) } });
  window.requestIdleCallback ??= (f, o) => setTimeout(() => f({ didTimeout: false, timeRemaining: () => 8 }), Math.min(o?.timeout ?? 1, 50));
  window.cancelIdleCallback ??= clearTimeout;
  if (window.top !== window) return;
  let told = false;
  const tell = (kind, what) => { if (!told) { told = true; seen.disconnect(); say("__TOKEN__" + kind + ":" + what); } };
  const fail = (why) => tell("fail", why);

  const HUMAN = /just a moment|verify(ing)? (that )?you('| a)re (a )?human|confirm (that )?you are human|are you a robot|attention required|unusual traffic/i;
  const EMBED = /^https:\/\/([\w-]+\.)*(youtube(-nocookie)?\.com\/embed|player\.vimeo\.com|open\.spotify\.com\/embed|w\.soundcloud\.com|player\.twitch\.tv)/;
  const added = (n) => {
    const name = n.nodeName;
    if (name === "VIDEO" || name === "AUDIO") { if (n.autoplay) fail("video"); }
    else if (name === "IFRAME") { if (EMBED.test(n.src)) fail("video"); else if (/captcha-delivery\.com|challenges\.cloudflare\.com\/.*\/(managed|interactive)/.test(n.src)) fail("human check"); }
    else if (name === "TITLE") { if (HUMAN.test(n.textContent)) fail("human check"); }
    else if (n.id === "challenge-form" || n.id === "cf-challenge-running") fail("human check");
  };
  const seen = new MutationObserver((list) => {
    for (const m of list) for (const n of m.addedNodes) {
      if (n.nodeType !== 1) continue;
      added(n);
      if (n.firstElementChild) n.querySelectorAll("video,audio,iframe,title").forEach(added);
    }
  });
  seen.observe(document, { childList: true, subtree: true });

  // Sound and video.
  const media = HTMLMediaElement.prototype, play = media.play;
  media.play = function (...a) { fail("video"); return play.apply(this, a); };
  addEventListener("click", (e) => {
    if (!e.isTrusted || window.__driftMeasuring) return;
    const path = e.composedPath();
    if (path.some((n) => n instanceof HTMLMediaElement)) return fail("video");
    const a = path.find((n) => n.tagName === "A" && n.href);
    if (a?.hasAttribute("download") && /^https?:/.test(a.href)) { e.preventDefault(); tell("file", a.href); }
  }, true);
  // Sign-in windows must stay connected to the page, which Servo's cannot yet.
  const open = window.open;
  window.open = function (u, n, f) { if (f && /width|height|popup/.test(f)) { fail("sign-in window"); return null; } return open.call(this, u, n, f); };
  // A web feature that is missing altogether.
  addEventListener("error", (e) => {
    const name = /(?:^|\W)([A-Z][A-Za-z]{4,}) is not defined/.exec(e.message || "")?.[1];
    if (name && /^(Media|Audio|RTC|Speech|Web[A-Z]|Video|Picture|Notification|Payment|Payload|Intl|Weak|Shared|Service)/.test(name) && !(name in window)) fail("feature " + name);
  });

  // Servo draws an icon without the colors the page gives it from outside.
  const colored = new WeakMap();
  const color = () => {
    for (const e of document.querySelectorAll("svg")) {
      const s = getComputedStyle(e), r = e.getBoundingClientRect();
      if (!r.width || r.top > innerHeight * 3 || colored.get(e) === s.color) continue;
      colored.set(e, s.color);
      e.setAttribute("color", s.color);
      const f = e.getAttribute("fill");
      if (r.width <= 48 && f === null) e.setAttribute("fill", s.fill && !/^rgb\(0, 0, 0\)$/.test(s.fill) ? s.fill : e.querySelector("[fill],[stroke],[class],style") && !/octicon|icon/i.test(e.getAttribute("class") || "") ? "black" : s.color);
    }
  };
  let due = 0;
  const recolor = () => { due ||= setTimeout(() => { due = 0; color(); }, 200); };
  addEventListener("DOMContentLoaded", () => { color(); new MutationObserver(recolor).observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "data-color-mode", "data-theme"] }); });
  addEventListener("load", color);
  addEventListener("scroll", recolor, { passive: true });

  // Icons cut out of a colored box with a mask are plain boxes in Servo.
  const masks = !CSS.supports("mask-image", "url(x)");
  const solid = (c) => !/^rgba\(.*, 0(\.0+)?\)$|transparent/.test(c);
  const boxy = (s, w, h) => w >= 10 && w <= 40 && Math.abs(w - h) < 6 && s.backgroundImage === "none" && solid(s.backgroundColor)
    && !/^rgb\(2[45]\d, 2[45]\d, 2[45]\d\)$/.test(s.backgroundColor) && parseFloat(s.borderTopLeftRadius) < 2 && +s.opacity > 0.1 && s.visibility === "visible";
  const boxes = () => {
    let n = 0, i = 0;
    for (const e of document.body.querySelectorAll("span,i,a,button,summary,div,label,li")) {
      if (++i > 1200) break;
      const r = e.getBoundingClientRect();
      if (r.width < 8 || r.top > innerHeight || r.bottom <= 0) continue;
      if (!e.firstChild) { if (/icon|chevron|arrow|logo/i.test(e.className) && boxy(getComputedStyle(e), r.width, r.height)) n++; continue; }
      if (r.width > 400) continue;
      for (const p of ["::before", "::after"]) {
        const s = getComputedStyle(e, p);
        if (s.content === '""' && boxy(s, parseFloat(s.width), parseFloat(s.height))) n++;
      }
      if (n > 2) return true;
    }
    return n > 2;
  };
  // Pages that wait for an animation Servo never ran.
  const unseen = () => {
    const h = [...document.querySelectorAll("h1,h2")].filter((e) => { const r = e.getBoundingClientRect(); return r.width > 80 && r.height > 10 && r.top < innerHeight && r.bottom > 0; });
    return h.length > 0 && h.every((e) => { for (let n = e, o = 1; n; n = n.parentElement) { o *= +getComputedStyle(n).opacity; if (o < 0.05) return true; } return false; });
  };
  const text = () => document.body.innerText.trim();
  const look = (last) => {
    if (told || !document.body) return;
    if (HUMAN.test(document.title) || (text().length < 600 && HUMAN.test(text()))) return fail("human check");
    if (masks && boxes()) return fail("icons");
    if (!last) return;
    if (unseen()) return fail("animation");
    if (text().length < 20 && !document.querySelector("img,svg,canvas,input")) return fail("blank page");
    say("__TOKEN__fine");
  };
  addEventListener("DOMContentLoaded", () => requestAnimationFrame(() => look(false)));
  addEventListener("load", () => { look(false); setTimeout(look, 300, false); setTimeout(look, 1200, true); });
  setTimeout(look, 1500, false);
})();

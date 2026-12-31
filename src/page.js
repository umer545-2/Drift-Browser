// Added to every page: link gestures, and a note of which fields were typed in.
(() => {
  if (window.top !== window) return;
  // The token shows a message came from this script and not from the page. The
  // native function is taken now, before the page can replace anything.
  const raw = window.webkit?.messageHandlers?.ipc ?? window.chrome?.webview ?? window.ipc;
  const post = raw.postMessage.bind(raw);
  const send = (s) => post("__TOKEN__" + s);
  // While elements are being picked for hiding, presses go to zap.js. These
  // come first here, before the page can add its own.
  for (const type of ["pointerdown", "pointerup", "mousedown", "mouseup", "click", "dblclick", "auxclick", "contextmenu", "keydown", "keyup", "keypress"])
    addEventListener(type, (e) => window.__driftGate?.(e), true);
  // The browser swaps engines as soon as the other one has something to show.
  if (window.webkit?.messageHandlers) try { new PerformanceObserver(() => send("painted")).observe({ type: "paint", buffered: true }); } catch {}
  // Sites like YouTube go from one video to the next without loading a page.
  window.navigation?.addEventListener("currententrychange", () => send("moved"));
  const typed = new Set();
  Object.defineProperty(window, "__driftTyped", {
    value: () => [...typed].some((e) => e.isConnected && (e.isContentEditable ? e.textContent.trim() : e.value)),
  });
  addEventListener("input", (e) => {
    const t = e.composedPath()[0];
    if (t?.type !== "search" && !/search|combobox/.test(t?.getAttribute?.("role") || "")) typed.add(t);
  }, true);
  addEventListener("submit", () => typed.clear(), true);
  const link = (e, kind) => {
    const a = e.composedPath().find((n) => n.tagName === "A" && n.href);
    if (!kind || !e.isTrusted || !a || !/^https?:/.test(a.href)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    send(`${kind}:${a.href}`);
  };
  addEventListener("click", (e) => link(e, e.metaKey || e.ctrlKey ? "tab" : e.shiftKey ? "glance" : e.altKey ? "split" : ""), true);
  addEventListener("auxclick", (e) => link(e, e.button === 1 ? "tab" : ""), true);
  addEventListener("keydown", (e) => {
    if (!e.isTrusted) return;
    if (e.key === "Escape") send("escape");
    // Shortcuts of mods. Also in index.html.
    if (e.repeat || !(e.metaKey || e.ctrlKey || e.altKey) || /^(Meta|Control|Alt|Shift)/.test(e.key)) return;
    const k = /^(Key|Digit)/.test(e.code) ? e.code.slice(-1) : e.key;
    send("key:" + [(e.metaKey || e.ctrlKey) && "mod", e.shiftKey && "shift", e.altKey && "alt", k.toLowerCase()].filter(Boolean).join("+"));
  }, true);
})();

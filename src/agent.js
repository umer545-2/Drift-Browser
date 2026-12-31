// Runs in a page only when a controller asks for something.
((op, a) => {
  const store = (window.__driftRefs ||= []);
  const shown = (e) => {
    const r = e.getBoundingClientRect(), s = getComputedStyle(e);
    return r.width > 0 && r.height > 0 && s.visibility !== "hidden" && s.display !== "none";
  };
  const secret = (e) =>
    e.type === "password" || /password|one-time-code|^cc-/.test(e.autocomplete || "");
  const label = (e) =>
    (e.getAttribute("aria-label") || e.labels?.[0]?.innerText || e.innerText || e.placeholder ||
      e.title || e.alt || e.querySelector?.("img[alt]")?.alt || e.name || "")
      .replace(/\s+/g, " ").trim().slice(0, 100);
  const pick = () => {
    const e = store[a.ref - 1];
    if (!e || !e.isConnected) throw new Error("That element is gone. Take a new snapshot.");
    e.scrollIntoView({ block: "center", behavior: "instant" });
    return e;
  };
  try {
    let out = "ok";
    if (op === "snapshot") {
      store.length = 0;
      const q = "a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[contenteditable=true]";
      const lines = [];
      for (const e of document.querySelectorAll(q)) {
        if (store.length >= 300) { lines.push("(more elements not shown)"); break; }
        if (!shown(e)) continue;
        store.push(e);
        let l = `[${store.length}] ${e.getAttribute("role") || e.tagName.toLowerCase()}`;
        if (e.tagName === "INPUT") l += `:${e.type}`;
        l += ` "${label(e)}"`;
        if (secret(e)) l += " (private field)";
        else if ("value" in e && e.value && e.tagName !== "BUTTON") l += ` value="${String(e.value).slice(0, 80)}"`;
        if (e.checked) l += " checked";
        if (e.disabled) l += " disabled";
        if (e.tagName === "A") l += ` -> ${e.href.slice(0, 160)}`;
        lines.push(l);
      }
      out = `${document.title}\n${location.href}\n\n${lines.join("\n")}`;
    } else if (op === "read_text") {
      out = `${document.title}\n${location.href}\n\n${(document.body?.innerText || "").slice(0, 60000)}`;
    } else if (op === "click") {
      const e = pick();
      for (const t of ["pointerdown", "mousedown", "pointerup", "mouseup"])
        e.dispatchEvent(new (t.startsWith("p") ? PointerEvent : MouseEvent)(t, { bubbles: true, cancelable: true, view: window }));
      e.click();
    } else if (op === "type") {
      const e = pick();
      if (secret(e)) throw new Error("Password, code and card fields must be filled in by the person.");
      e.focus();
      if (e.isContentEditable) {
        getSelection().selectAllChildren(e);
        document.execCommand("insertText", false, a.text);
      } else if (e.tagName === "SELECT") {
        const o = [...e.options].find((o) => o.value === a.text || o.text.trim() === a.text);
        if (!o) throw new Error("No such option.");
        e.value = o.value;
      } else if (e.tagName === "INPUT" || e.tagName === "TEXTAREA") {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e), "value").set.call(e, a.text);
      } else throw new Error("That element does not take text.");
      e.dispatchEvent(new Event("input", { bubbles: true }));
      e.dispatchEvent(new Event("change", { bubbles: true }));
      if (a.submit) {
        const k = { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true };
        const go = e.dispatchEvent(new KeyboardEvent("keydown", k));
        e.dispatchEvent(new KeyboardEvent("keyup", k));
        if (go && e.form) e.form.requestSubmit();
      }
    } else if (op === "scroll") {
      scrollBy({ top: innerHeight * a.screens, behavior: "instant" });
      out = `at ${Math.round(scrollY)} of ${Math.round(document.documentElement.scrollHeight - innerHeight)}`;
    }
    return JSON.stringify({ ok: out });
  } catch (e) {
    return JSON.stringify({ error: String(e.message || e) });
  }
})

const MINUTES = 25;
let ends = 0;

const button = drift.button({ title: "Focus timer", onClick: toggle });
button.classList.add("focus-timer");

function toggle() {
  ends = ends ? 0 : Date.now() + MINUTES * 60_000;
  show();
}

function show() {
  const left = ends ? Math.max(0, Math.ceil((ends - Date.now()) / 1000)) : MINUTES * 60;
  if (ends && !left) {
    ends = 0;
    // What a mod saves is still there the next time Drift opens.
    const done = drift.load("done", 0) + 1;
    drift.save("done", done);
    drift.toast(`Time for a break. That was session ${done}.`);
    return show();
  }
  button.textContent = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
  button.title = ends ? "Stop the focus timer" : "Start the focus timer";
  button.classList.toggle("running", !!ends);
}

drift.command("Start or stop the focus timer", toggle);
drift.key("mod+shift+u", toggle);
setInterval(() => ends && show(), 1000);
show();

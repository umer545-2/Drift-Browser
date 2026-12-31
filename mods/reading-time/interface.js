const button = drift.button({ where: "address", title: "Reading time" });

async function count() {
  button.hidden = true;
  if (!drift.tab) return;
  // This function runs inside the open page, and its answer comes back here.
  const words = await drift.inPage(() => {
    const text = document.querySelector("article, [role=main], main");
    return text ? text.innerText.split(/\s+/).length : 0;
  });
  button.hidden = words < 300;
  button.textContent = `${Math.round(words / 230)} min`;
  button.title = `About ${words} words`;
}

drift.on("loaded", count);
drift.on("tab", count);
count();

"use strict";
const el = (id) => document.getElementById(id);
if (el("activationCode") && location.hash) {
  el("activationCode").value = location.hash.slice(1);
  history.replaceState(null, "", location.pathname);
}
const profile = document.querySelector(".profile");
if (profile) {
  document.addEventListener("click", (e) => {
    if (!profile.contains(e.target)) profile.open = false;
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && profile.open) {
      profile.open = false;
      profile.querySelector("summary").focus();
    }
  });
}
for (const button of document.querySelectorAll("[data-confirm]")) button.onclick = () => confirm(button.dataset.confirm);

if (el("gallery")) {
  const cards = Array.from(document.querySelectorAll(".card"));
  const normalize = (value) =>
    value
      .normalize("NFKD")
      .toLowerCase()
      .replace(/[\p{M}\p{P}]/gu, "");
  function filter() {
    const words = normalize(el("search").value).trim().split(/\s+/);
    const group = el("collection").value;
    const sort = el("sort").value;
    const title = (card) => card.querySelector("h2").textContent;
    cards.sort(
      (a, b) =>
        (sort === "az" ? 0 : (a.dataset.time - b.dataset.time) * (sort === "oldest" ? 1 : -1)) || title(a).localeCompare(title(b)),
    );
    let count = 0;
    for (const card of cards) {
      const haystack = normalize(title(card) + " " + card.dataset.collection + " " + card.dataset.more);
      card.hidden = (group && group !== card.dataset.collection) || !words.every((word) => haystack.includes(word));
      if (!card.hidden) count++;
      el("gallery").append(card);
    }
    el("empty").hidden = count !== 0;
    el("results").textContent = count + " matching " + (count === 1 ? "title" : "titles");
  }
  el("clear").onclick = () => {
    el("search").value = el("collection").value = "";
    filter();
    el("search").focus();
  };
  el("search").oninput = el("collection").onchange = el("sort").onchange = filter;
  filter();
}
if (el("screen")) {
  const v = el("screen");
  const chapters = Array.from(document.querySelectorAll(".chapter"));
  const stamp = (s) => Math.floor(s / 60) + ":" + String(Math.floor(s % 60)).padStart(2, "0");
  let held = false;
  const tick = () => {
    if (!held) {
      el("stamp").value = stamp(v.currentTime);
      el("at").value = v.currentTime.toFixed(3);
    }
    const active = chapters.findLast((c) => Number(c.dataset.seek) <= v.currentTime);
    for (const c of chapters) c.classList.toggle("current", c === active);
  };
  v.ontimeupdate = tick;
  v.onerror = () => (el("mediaError").hidden = false);
  if (v.error) v.onerror();
  el("note").onfocus = () => {
    v.pause();
    tick();
  };
  el("note").oninput = () => {
    held = !!el("note").value.trim();
    if (!held) tick();
  };
  const tabs = (notes) => {
    if (!el("chapters")) return;
    el("notesTab").setAttribute("aria-pressed", String(notes));
    el("chapterTab").setAttribute("aria-pressed", String(!notes));
    el("notes").hidden = !notes;
    el("chapters").hidden = notes;
  };
  if (el("chapterTab")) {
    el("chapterTab").onclick = () => tabs(false);
    el("notesTab").onclick = () => tabs(true);
  }
  for (const b of document.querySelectorAll("[data-seek]"))
    b.onclick = () => {
      v.currentTime = Number(b.dataset.seek);
      tick();
      v.play().catch(() => {});
    };
  const params = new URLSearchParams(location.search);
  if (params.has("notes")) {
    const at = sessionStorage.getItem("position:" + location.pathname);
    if (at) v.currentTime = Number(at);
    sessionStorage.removeItem("position:" + location.pathname);
    history.replaceState(null, "", location.pathname);
  }
  for (const f of document.querySelectorAll(".rail form"))
    f.onsubmit = () => {
      sessionStorage.setItem("position:" + location.pathname, v.currentTime);
    };
}
if (el("upload")) {
  el("id_video").onchange = () => {
    const title = el("id_title"),
      file = el("id_video").files[0];
    if (title && !title.value && file) title.value = file.name.replace(/\.mp4$/i, "").replace(/[-_]+/g, " ");
  };
  el("upload").form.onsubmit = () => {
    el("upload").textContent = "Adding…";
    el("upload").disabled = true;
  };
}
window.addEventListener("pageshow", (e) => {
  if (e.persisted) location.reload();
});

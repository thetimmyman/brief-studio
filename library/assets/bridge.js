/* Only present when serving the authenticated editor on this machine. */
(() => {
  window.addEventListener("pageshow", (e) => {
    if (e.persisted) location.reload();
  });
  const params = new URLSearchParams(location.search);
  on("libraryHome", () => location.assign("/"));
  const keep = $("keep");
  on("keep", async () => {
    if (keep.disabled) return;
    const snapshot = JSON.stringify(project);
    keep.disabled = true;
    try {
      const r = await fetch("/revisions/", {
        method: "POST",
        headers: { "X-CSRFToken": keep.dataset.token, "Content-Type": "application/json" },
        body: snapshot,
        redirect: "error",
      });
      if (r.status !== 201) throw Error();
      const { url } = await r.json();
      if (JSON.stringify(project) === snapshot) {
        dirty = false;
        $("state").textContent = "Saved to library";
        history.replaceState(null, "", "/studio/?source=" + encodeURIComponent(url));
      }
      notice("Saved a new copy in Saved briefs.");
    } catch {
      notice("Couldn’t save. Download a local copy, then check your login and project size.");
    } finally {
      keep.disabled = false;
    }
  });
  const source = params.get("source");
  if (source) {
    document.querySelector("main").inert = true;
    document.querySelector("header").inert = true;
    $("state").textContent = "Opening…";
    (async () => {
      try {
        if (!/^\/(script|revision|source)\/[a-f0-9-]{36}\/$/.test(source)) throw Error();
        const response = await fetch(source, { redirect: "error" });
        if (!response.ok) throw Error();
        const fromScript = source.startsWith("/script/");
        replace(Project.read(await response.json()), fromScript);
        $("state").textContent = fromScript ? "Script draft" : "Saved copy";
        if (fromScript) notice("New draft from the script and review notes. Check each slide and add voice before export.");
      } catch {
        location.replace("/?unavailable=1");
      } finally {
        document.querySelector("main").inert = false;
        document.querySelector("header").inert = false;
      }
    })();
  } else if (params.has("new")) $("new").click();
})();

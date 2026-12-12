/* Only present when serving the authenticated editor on this machine. */
(() => {
  window.addEventListener("pageshow", (e) => {
    if (e.persisted) location.reload();
  });
  const params = new URLSearchParams(location.search);
  on("libraryHome", () => location.assign("/"));
  const keep = $("keep");
  let parent = null;
  on("keep", async () => {
    if (keep.disabled) return;
    const snapshot = JSON.stringify(project);
    keep.disabled = true;
    try {
      const r = await fetch("/revisions/", {
        method: "POST",
        headers: {
          "X-CSRFToken": keep.dataset.token,
          "Content-Type": "application/json",
          ...(parent?.project === project ? { "X-Parent-Production": parent.id } : {}),
        },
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
  on("export", () => {
    exportsPanel();
    const attach = parent?.project === project ? parent.id : null;
    const button = document.createElement("button");
    button.className = "choice";
    button.id = "libraryCut";
    button.disabled = $("cut").disabled;
    button.textContent = attach ? "Save next cut to this video" : "Save video and slides to library";
    const hint = document.createElement("small");
    hint.textContent = "Keep the narrated movie, editable source, slides and production ZIP together on this computer.";
    button.append(hint);
    $("printBrief").before(button);
    on("libraryCut", async () => {
      if (job) return;
      job = new AbortController();
      const signal = job.signal;
      $("panel").inert = true;
      $("close").textContent = "Cancel";
      try {
        const movie = await Film.render(project, notice, signal);
        signal.throwIfAborted();
        notice("Preparing slides and editable source…");
        const archive = await Outputs.packet(project, movie);
        signal.throwIfAborted();
        if (archive.size > 512 * 1024 ** 2) throw Error("This cut exceeds 512 MB. Split the project or download a Production ZIP.");
        const form = new FormData();
        form.set("packet", archive, "production.zip");
        if (attach) form.set("parent", attach);
        notice("Verifying the cut in your local library…");
        $("close").disabled = true;
        const response = await fetch("/produce/", {
          method: "POST",
          headers: { "X-CSRFToken": keep.dataset.token },
          body: form,
          redirect: "error",
        });
        const result = await response.json();
        if (response.status !== 201) throw Error(result.error || "Could not save this cut.");
        dirty = false;
        parent = { project, id: result.source.split("/")[2] };
        history.replaceState(null, "", "/studio/?source=" + encodeURIComponent(result.source));
        $("state").textContent = "Cut saved";
        button.id = "openCut";
        button.textContent = "Open saved video and files ↗";
        button.onclick = () => location.assign(result.watch);
        button.scrollIntoView({ block: "nearest" });
        notice("Saved to Videos. The original project is included.");
      } catch (e) {
        notice(
          signal.aborted
            ? "Export canceled."
            : e instanceof TypeError
              ? "Couldn’t save. Check your library after signing in or download a Production ZIP."
              : e.message,
        );
      } finally {
        job = null;
        $("panel").inert = false;
        $("close").disabled = false;
        $("close").textContent = "×";
      }
    });
  });

  const source = params.get("source");
  if (source) {
    document.querySelector("main").inert = true;
    document.querySelector("header").inert = true;
    $("state").textContent = "Opening…";
    (async () => {
      const withMedia = source.startsWith("/scenes/");
      try {
        if (!/^\/(script|revision|source|assemble|scenes)\/[a-f0-9-]{36}\/$/.test(source)) throw Error();
        let options = { redirect: "error" };
        if (withMedia) {
          job = new AbortController();
          show(
            "Preparing your scene draft",
            "<p>Reading the original soundtrack and one still per chapter. Your movie stays unchanged.</p>",
          );
          $("close").textContent = "Cancel";
          options = { ...options, method: "POST", signal: job.signal, headers: { "X-CSRFToken": keep.dataset.token } };
        }
        const response = await fetch(source, options);
        if (!response.ok) throw Error();
        const fromScript = withMedia || source.startsWith("/script/");
        const opened = Project.read(await response.json());
        if (fromScript && profileBrand && !opened.style) opened.style = Project.style(profileBrand);
        replace(opened, fromScript);
        const remembered = response.headers.get("X-Parent-Production");
        if (remembered) parent = { project, id: remembered };
        if (source.startsWith("/assemble/")) parent = { project, id: source.split("/")[2] };
        $("state").textContent = fromScript ? "Script draft" : "Saved copy";
        if (withMedia) {
          $("state").textContent = "Scene draft";
          notice("Each scene uses a still and its original mixed audio. Review boundaries, headings and timing before export.");
        } else if (fromScript) notice("New draft from the script and review notes. Check each slide and add voice before export.");
      } catch {
        if (withMedia && /^\/scenes\/[a-f0-9-]{36}\/$/.test(source)) {
          const reason = job?.signal.aborted ? "" : "?capture=failed";
          location.replace(source.replace("/scenes/", "/watch/") + reason);
        } else location.replace("/?unavailable=1");
      } finally {
        job = null;
        $("close").textContent = "×";
        document.querySelector("main").inert = false;
        document.querySelector("header").inert = false;
      }
    })();
  } else if (params.has("new")) $("new").click();
})();

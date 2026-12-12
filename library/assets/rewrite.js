/* Revise the selected slide by explicit request, with a preview before applying. */
function rewriteScene(writer, send, direction = "") {
  const original = current();
  const scene = {
    layout: original.layout,
    headline: original.title,
    body: original.body,
    spoken: original.say,
    source: original.source,
    value: original.layout === "metric" ? original.value : "",
    data: original.layout === "chart" ? original.data : "",
  };
  const rows = (arr) =>
    arr
      .map((t) => t.trim().replace(/\s+/g, " "))
      .filter(Boolean)
      .join("\n");
  const preview = (text) => '<p style="white-space:pre-wrap;overflow-wrap:anywhere">' + esc(text) + "</p>";
  const shown = [Project.layouts[scene.layout], scene.headline, scene.body, scene.value, scene.data, scene.spoken]
    .filter(Boolean)
    .join("\n");
  const source = scene.source.trim();
  show(
    "Rewrite slide " + num(index + 1),
    "<p>Review the text below. Only these fields, the source below and your instruction will go to " +
      esc(writer) +
      ". Images, audio, style files and private feedback stay here.</p>" +
      preview(shown) +
      (source
        ? "<details><summary>Source included in the request</summary>" + preview(source) + "</details>"
        : '<p class="warning">Add a source in the editor before asking for a rewrite.</p>') +
      '<label>What should change?<textarea rows="3" id="rewriteRequest" maxlength="800" placeholder="Make the headline state the decision. Keep the threshold exact."></textarea></label>' +
      '<div class="tools"><button class="primary" id="rewriteGo" ' +
      (source ? "" : "disabled") +
      '>Suggest changes</button><button id="rewriteBack">Return to slide</button></div>',
  );
  $("rewriteRequest").value = direction;
  on("rewriteBack", () => {
    $("modal").close();
    if (!source) $("source").focus();
  });
  on("rewriteGo", async () => {
    const instruction = $("rewriteRequest").value.trim();
    if (!instruction) {
      $("rewriteRequest").focus();
      notice("Describe the change you want.");
      return;
    }
    if (job) return;
    job = new AbortController();
    const signal = job.signal;
    $("close").textContent = "Cancel";
    $("close").setAttribute("aria-label", "Cancel rewrite");
    $("panel").inert = true;
    notice("Writing one slide…");
    let reply;
    try {
      reply = await send("scene", { scene, direction: instruction }, signal);
      signal.throwIfAborted();
    } catch (e) {
      notice(signal.aborted ? "Rewrite cancelled. Your slide is unchanged." : e.message);
      return;
    } finally {
      job = null;
      $("close").textContent = "×";
      $("close").setAttribute("aria-label", "Close");
      $("panel").inert = false;
    }
    const updated = { ...original, title: rows([reply.headline]), body: rows(reply.lines), say: Drafts.spoken(reply.spoken) };
    const issues = Stage.plan(project, updated).issues;
    if (!updated.say.trim()) issues.push("Add narration.");
    const result = [updated.title, updated.body, updated.say].join("\n");
    const evidence = source.replace(/^\[\d+\]\s*/gm, "");
    const flags = Drafts.claims(result, evidence);
    const figures = Drafts.unmatched(result, evidence);
    if (figures.length) flags.push("Check figures against the source — " + figures.join(", ") + ".");
    if (reply.check.trim()) flags.push(reply.check.trim());
    const changedSpeech = original.audio && original.say !== updated.say;
    show(
      "Review the suggested changes",
      '<canvas id="proposedSlide" width="1024" height="576" aria-label="Suggested slide"></canvas>' +
        preview(updated.say) +
        "<details><summary>Original text</summary>" +
        preview(shown) +
        "</details>" +
        "<details><summary>Compare with source</summary>" +
        preview(source) +
        "</details>" +
        [...issues, ...flags].map((t) => '<p class="warning">' + esc(t) + "</p>").join("") +
        (changedSpeech ? "<p>The current recording will need updating. Your old audio stays attached.</p>" : "") +
        '<div class="tools"><button id="acceptRewrite" class="primary" ' +
        (issues.length ? "disabled" : "") +
        '>Apply to this slide</button><button id="retryRewrite">Edit request</button><button id="discardRewrite">Keep original</button></div>',
    );
    Stage.draw($("proposedSlide"), Stage.plan(project, updated), Project.timeline(project).scenes[index]);
    $("modal").scrollTop = 0;
    on("discardRewrite", () => {
      $("modal").close();
    });
    on("retryRewrite", () => rewriteScene(writer, send, instruction));
    on("acceptRewrite", () => {
      if (current() !== original) throw Error("Reopen the slide to review changes.");
      Object.assign(original, { title: updated.title, body: updated.body, say: updated.say });
      for (const text of flags)
        if (!original.notes.some((n) => n.text === text && !n.done)) original.notes.push({ text, at: 0, done: false });
      changed();
      $("modal").close();
      selectScene();
      notice(
        changedSpeech
          ? "Slide updated. Refresh its voice before export."
          : "Slide updated. Check your sources and save a revision.",
      );
    });
  });
}

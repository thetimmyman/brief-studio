/* An owner can explicitly request speech for selected script lines. */
(() => {
  const voices = JSON.parse($("voiceNames").textContent);
  const generated = (s) => s.audio?.provider.startsWith("kokoro-v1/") || s.audio?.provider.startsWith("python-v1/");
  const available = (s) => s.say.trim() && (!s.audio || generated(s));
  const missing = (s) => available(s) && Project.voice(s) !== "ready";
  const builtIn = $("tts").onclick;
  $("tts").textContent = "Generate voice";
  let last = 0;
  on("tts", () => {
    const focus = current();
    const batch = project.scenes.filter(missing);
    const all = project.scenes.filter(available);
    const locked = project.scenes.filter((s) => s.audio && !generated(s)).length;
    show(
      "Generate narration",
      '<label>Voice<select id="speaker"></select></label><p>Only the selected narration goes to your configured voice tool. Each new line gets its own timing cue.</p>' +
        (locked
          ? "<p>" +
            locked +
            " existing recording" +
            (locked === 1 ? " is" : "s are") +
            " protected. Remove a recording first if you want to replace it.</p>"
          : "") +
        '<button id="speakMissing" class="choice primary" ' +
        (!batch.length ? "disabled" : "") +
        ">Generate missing or changed narration<small>" +
        batch.length +
        " of " +
        project.scenes.length +
        " scenes</small></button>" +
        '<button id="speakHere" class="choice" ' +
        (!available(focus) ? "disabled" : "") +
        ">Generate this scene<small>" +
        esc(focus.title) +
        "</small></button>" +
        '<button id="speakAll" class="choice" ' +
        (!all.length ? "disabled" : "") +
        ">Regenerate all eligible scenes<small>Replace generated voices and fill gaps across " +
        all.length +
        " scenes.</small></button>" +
        '<button id="voiceGuide">Desktop voice tools</button>',
    );
    voices.forEach((v, i) => $("speaker").add(new Option(v, i)));
    $("speaker").selectedIndex = last;
    on("voiceGuide", builtIn);
    on("speakMissing", () => voice(batch));
    on("speakHere", () => voice([focus]));
    on("speakAll", () => {
      if (!all.some((s) => s.audio) || confirm("Replace generated voices and timing cues? Save a revision first to keep them."))
        return voice(all);
    });
  });
  async function voice(scenes) {
    if (job || !scenes.length) return;
    last = $("speaker").selectedIndex;
    const lines = scenes.map((s) => s.say);
    job = new AbortController();
    const signal = job.signal;
    $("close").textContent = "Cancel";
    $("close").setAttribute("aria-label", "Cancel narration");
    show(
      "Generating narration",
      "<p>Preparing " +
        scenes.length +
        " scene" +
        (scenes.length === 1 ? "" : "s") +
        " with " +
        esc(voices[last]) +
        '. Unchanged lines can reuse local audio.</p><progress aria-label="Generating voice" style="width:100%;accent-color:var(--brand)"></progress><small>Cancel leaves your project as it was. The current job may still finish in the local cache.</small>',
    );
    try {
      const r = await fetch("/narrate/", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-CSRFToken": $("keep").dataset.token },
        body: JSON.stringify({ speaker: last, lines }),
        signal,
        redirect: "error",
      });
      const data = await r.json();
      signal.throwIfAborted();
      if (!r.ok) throw Error(data.error || "Narration is unavailable.");
      if (
        data.audio.length !== scenes.length ||
        scenes.some((s, i) => !project.scenes.includes(s) || s.say !== lines[i] || data.audio[i]?.text !== s.say)
      )
        throw Error("The script changed. Please try again.");
      const checked = Project.read({
        version: 1,
        title: project.title,
        theme: project.theme,
        scenes: scenes.map((s, i) => ({ ...s, audio: data.audio[i] })),
      });
      for (const [i, s] of scenes.entries()) s.audio = checked.scenes[i].audio;
      Film.clear();
      changed();
      refresh();
      $("modal").close();
      notice("Narration added. Listen through the scenes, then save a revision.");
    } catch (err) {
      $("modal").close();
      notice(signal.aborted ? "Narration cancelled. No audio was replaced." : err.message);
    } finally {
      job = null;
      $("close").textContent = "×";
      $("close").setAttribute("aria-label", "Close");
    }
  }
})();

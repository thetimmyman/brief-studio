/* Review two local project files without inheriting their branding, recordings or notes. */
function compareDrafts() {
  show(
    "Compare two drafts",
    "<p>Choose two <strong>.brief.json</strong> files made from the same brief. The editor will shuffle them and hide the filenames until you vote.</p>" +
      "<p>Compare the argument, evidence and spoken text. Images and audio are omitted. The wording and sources can still identify the author.</p>" +
      '<label>Choose both files together<input id="pairFiles" type="file" multiple accept=".json"></label><small>Nothing is uploaded. Your open project stays unchanged.</small>',
  );
  const input = $("pairFiles");
  input.onchange = safe(async () => {
    const files = Array.from(input.files);
    input.value = "";
    if (files.length !== 2) throw Error("Choose exactly two project files together.");
    const pair = await Promise.all(
      files.map(async (file, i) => {
        const project = Project.read(JSON.parse(await file.text()));
        // Only the fields on the slide and spoken script participate in the comparison.
        const scenes = project.scenes.map(({ id, layout, title, body, value, data, say, source }) => ({
          id,
          layout,
          title,
          body,
          value,
          data,
          say,
          source,
        }));
        const text = Project.read({ version: 1, title: "Draft", theme: "Harbor", scenes });
        return { text, file: file.name, position: i + 1 };
      }),
    );
    if (!input.isConnected || !$("modal").open) return;
    if (crypto.getRandomValues(new Uint8Array(1))[0] & 1) pair.reverse();
    displayPair(pair);
  });
}
function displayPair(pair) {
  const criteria = {
    evidence: "Which drafts are supported by the sources?",
    decision: "Which makes the decision clearer?",
    story: "Which builds the stronger argument?",
    originality: "Which opening is more memorable and specific?",
    narration: "Which would sound more natural aloud?",
    present: "Which would you bring to the meeting?",
  };
  const scored = Object.entries(criteria)
    .map(([id, prompt]) => {
      const answers =
        id === "evidence"
          ? { A: "A only", B: "B only", both: "Both", neither: "Neither", unknown: "Can’t verify" }
          : { A: "Draft A", B: "Draft B", tie: "Tie", neither: "Neither" };
      return (
        "<label>" +
        esc(prompt) +
        '<select id="vote-' +
        id +
        '"><option value="">Choose…</option>' +
        Object.entries(answers)
          .map(([value, answer]) => '<option value="' + value + '">' + answer + "</option>")
          .join("") +
        "</select></label>"
      );
    })
    .join("");
  const lane = (key) =>
    '<section class="lane" id="lane' +
    key +
    '"><div class="bar"><h2>Draft ' +
    key +
    '</h2><span class="space"></span>' +
    '<button id="back' +
    key +
    '" aria-label="Previous slide in ' +
    key +
    '">←</button><strong id="pos' +
    key +
    '"></strong>' +
    '<button id="forward' +
    key +
    '" aria-label="Next slide in ' +
    key +
    '">→</button></div>' +
    '<canvas id="slide' +
    key +
    '" width="1024" height="576"></canvas><p id="said' +
    key +
    '"></p>' +
    '<details><summary>Evidence</summary><p id="cited' +
    key +
    '"></p></details></section>';
  show(
    "Which brief would you present?",
    '<p class="hint">Use the arrows to review each draft. Both use the same theme. Read the scripts aloud and check the claims against your original sources.</p>' +
      '<div id="pairLanes">' +
      lane("A") +
      lane("B") +
      "</div>" +
      '<div id="ballot">' +
      scored +
      '</div><div class="tools"><button class="primary" id="revealPair">Reveal files</button></div>' +
      '<div id="resultPair" role="status"></div>',
  );
  $("modal").scrollTop = 0;
  for (const [i, key] of ["A", "B"].entries()) {
    const p = pair[i].text;
    const tl = Project.timeline(p);
    let n = 0;
    function paint() {
      const s = p.scenes[n];
      $("pos" + key).textContent = n + 1 + " / " + p.scenes.length;
      $("back" + key).disabled = n === 0;
      $("forward" + key).disabled = n === p.scenes.length - 1;
      $("slide" + key).setAttribute("aria-label", s.title + " " + s.value + " " + s.body + " " + s.data);
      Stage.draw($("slide" + key), Stage.plan(p, s), tl.scenes[n]);
      $("said" + key).textContent = (s.layout === "image" ? "[Exhibit omitted] " : "") + (s.say || "No narration.");
      $("cited" + key).textContent = s.source || "No sources supplied.";
    }
    on("back" + key, () => {
      n--;
      paint();
    });
    on("forward" + key, () => {
      n++;
      paint();
    });
    paint();
  }
  on("revealPair", () => {
    const votes = {};
    for (const id in criteria) {
      const item = $("vote-" + id);
      if (!item.value) {
        item.focus();
        notice("Choose a response for every question before revealing the files.");
        return;
      }
      votes[id] = item.value;
    }
    $("message").textContent = "";
    const verdict = { version: 1, order: { A: pair[0].position, B: pair[1].position }, votes };
    for (const item of $("ballot").querySelectorAll("select")) item.disabled = true;
    $("revealPair").disabled = true;
    $("resultPair").innerHTML =
      "<p><strong>Draft A</strong> · " +
      esc(pair[0].file) +
      "<br><strong>Draft B</strong> · " +
      esc(pair[1].file) +
      "</p>" +
      (votes.evidence !== "both" ? '<p class="warning">Resolve evidence gaps before sharing the preferred draft.</p>' : "") +
      '<button id="scorecard">Download scorecard</button><small>Includes your votes and the order of the chosen files. Filenames and project content are excluded.</small>';
    on("scorecard", () => download(JSON.stringify(verdict, null, 2), "Comparison.json", "application/json"));
    $("resultPair").scrollIntoView({ block: "nearest" });
  });
}

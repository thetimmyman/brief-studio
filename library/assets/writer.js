/* Optional signed-in writer. Never serialize the open project into a request. */
(() => {
  const label = JSON.parse($("writerName").textContent);
  const model = esc(label);
  let currentRun = null;
  const defaults = {
    audience: "Operations leadership",
    decision: "Approve a four-week trial of staggered morning appointments starting Monday with existing staff.",
    facts: [
      "May gate log. Drivers arriving before 10 a.m. waited a median of 42 minutes.",
      "Later arrivals waited a median of 18 minutes.",
      "Three deliveries often arrive together.",
      "Proposal. Try staggered morning appointments for four weeks starting Monday with existing staff.",
      "Dispatch offers separate times. The dock lead logs waits. Operations monitors late departures.",
      "Target. At most 25 minutes median morning wait with no increase in late departures.",
      "If departures slip, go back to the previous schedule. The site manager reports in week five.",
    ].join("\n"),
    direction: "Ask for the decision early. Use direct, conversational language.",
    target: 45,
  };
  function form(values = {}) {
    show(
      "Draft with " + label,
      "<p>Start with the decision. The writer will draft the slides and script, then check both against your evidence.</p>" +
        '<label>Audience<input id="wa" maxlength="240" placeholder="Operations leadership" required></label>' +
        '<label>Decision or next step<textarea id="wd" rows="2" maxlength="600" placeholder="What do you want them to approve or do?" required></textarea></label>' +
        '<label>Evidence and constraints<textarea id="wf" rows="4" maxlength="16000" placeholder="One source, observation or constraint per line. Include units, dates, owners and caveats." required></textarea></label>' +
        '<div class="tools"><select id="wt" aria-label="Target duration"><option value="45">45 sec · 5 slides</option><option value="90">90 sec · 8 slides</option><option value="150">2 min 30 · 12 slides</option></select>' +
        '<button id="exampleWriter">Use fictional example</button></div>' +
        '<label>Writing direction <span class="hint" style="display:inline">(optional)</span><input id="wi" maxlength="600" placeholder="Open with a comparison. Keep the tone conversational."></label>' +
        (profileBrand
          ? '<label class="note"><input type="checkbox" id="wb" checked> Apply ' +
            esc(profileBrand.name) +
            " after drafting</label>"
          : "") +
        "<small>Only these text inputs, generated text and checks go to " +
        model +
        ". Files, branding and your current project stay out. Submit only approved material.</small>" +
        '<div class="tools"><button class="primary" id="makeDraft">Draft and review</button><button id="planOnly">Choose an opening first</button></div>',
    );
    function fill(v) {
      $("wa").value = v.audience || "";
      $("wd").value = v.decision || "";
      $("wf").value = v.facts || "";
      $("wt").value = String(v.target || 45);
      $("wi").value = v.direction || "";
    }
    fill(values);
    if ($("wb") && values.branded !== undefined) $("wb").checked = values.branded;
    on("exampleWriter", () => {
      if (["wa", "wd", "wf", "wi"].every((id) => !$(id).value) || confirm("Replace these notes with the fictional example?"))
        fill(defaults);
    });
    function start(pause) {
      for (const id of ["wa", "wd", "wf"]) {
        if (!$(id).value.trim()) {
          $(id).focus();
          notice("Add your audience, decision and supporting evidence.");
          return;
        }
      }
      if (Project.lines($("wf").value).length > 80) {
        notice("Combine related observations into at most 80 source lines.");
        return;
      }
      const brief = {
        audience: $("wa").value.trim(),
        decision: $("wd").value.trim(),
        facts: $("wf").value.trim(),
        direction: $("wi").value.trim(),
        target: Number($("wt").value),
      };
      currentRun = { brief, branded: Boolean($("wb")?.checked), pause };
      return run(currentRun);
    }
    on("makeDraft", () => start(false));
    on("planOnly", () => start(true));
    $("wa").focus();
  }
  function withEvidence(brief, plan) {
    const evidence = brief.facts + "\n" + brief.decision;
    const safe = (text) => text && !Drafts.unmatched(text, evidence).length && !Drafts.claims(text, evidence).length;
    const fallback = ["Open with the strongest documented observation.", "Lead with the decision and its main constraint."];
    const removed = plan.openings.filter((x) => !safe(x)).length;
    const openings = plan.openings.map((x, i) => (safe(x) ? x : fallback[i]));
    return {
      openings,
      choice: plan.choice,
      reason: removed
        ? "Studio replaced an opening that raised a source question. Choose the angle that best fits the evidence."
        : plan.reason,
      arc: plan.arc.filter(safe).length ? plan.arc.filter(safe) : ["Evidence, proposal, decision"],
      cautions: plan.cautions.filter(safe),
    };
  }
  function choose(state) {
    const { plan } = state;
    show(
      "Choose an opening",
      "<p>Each option leads to a new draft. Check the wording against your sources.</p>" +
        plan.openings
          .map(
            (text, i) =>
              '<button class="choice" id="angle' +
              i +
              '">' +
              esc(text) +
              "<small>Use opening " +
              (i + 1) +
              (plan.choice === i + 1 ? " · Writer’s pick" : "") +
              "</small></button>",
          )
          .join("") +
        "<p>" +
        esc(plan.reason) +
        '</p><button id="editInput">Edit inputs</button>',
    );
    for (let i = 0; i < 2; i++)
      on("angle" + i, () => {
        currentRun = {
          brief: state.brief,
          branded: state.branded,
          plan: { ...plan, choice: i + 1, reason: "The author chose this opening." },
        };
        return run(currentRun);
      });
    on("editInput", () => form({ ...state.brief, branded: state.branded }));
  }
  async function call(stage, body, signal) {
    const r = await fetch("/writer/" + stage + "/", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-CSRFToken": $("keep").dataset.token },
      body: JSON.stringify(body),
      signal,
      redirect: "error",
    });
    const data = await r.json();
    if (!r.ok) throw Error(data.error || "Writing is unavailable.");
    return data;
  }
  function inspect(state, draft) {
    const { project: raw, checks } = Drafts.convert(state.brief, draft);
    if (state.branded && profileBrand) raw.style = profileBrand;
    const p = Project.read(raw);
    const fit = Outputs.issueList(p);
    const timeline = Project.timeline(p);
    const seconds = Math.round(timeline.total);
    const pacing = Outputs.warnings(p, false).filter((t) => t.includes("repeated narration"));
    if (Math.abs(seconds - state.brief.target) > state.brief.target * 0.2)
      pacing.push("Estimated " + seconds + " seconds. Aim closer to " + state.brief.target + " seconds.");
    timeline.scenes.forEach((s) => {
      if (s.dur > 21) pacing.push(s.id + " • Shorten the narration to under 20 seconds.");
    });
    const issues = [...checks, ...fit, ...pacing];
    return { p, seconds, checks: issues, fit, priority: checks.length * 1000 + fit.length * 20 + pacing.length };
  }
  // Apply each proposed correction independently. A rewrite must pass the same
  // renderer and source checks as the draft it would replace.
  function proofread(state, base, report) {
    let draft = base,
      accepted = inspect(state, draft);
    const changed = [],
      seen = new Set();
    for (const edit of report.edits) {
      const i = edit.scene - 1;
      const old = draft.slides[i];
      if (!old || seen.has(i)) continue;
      seen.add(i);
      const { headline, lines, spoken, refs } = edit;
      const next = { ...draft, slides: draft.slides.slice() };
      next.slides[i] = { ...old, headline, lines, spoken, refs };
      const attempt = inspect(state, next);
      if (
        attempt.priority > accepted.priority ||
        attempt.fit.length > accepted.fit.length ||
        attempt.p.scenes[i].notes.length > accepted.p.scenes[i].notes.length
      )
        continue;
      draft = next;
      accepted = attempt;
      changed.push("Slide " + edit.scene + " • " + edit.reason);
    }
    state.applied = changed;
    return accepted;
  }
  function progress(n, text, detail) {
    show(
      "Drafting with " + label,
      '<p id="pass" role="status"><strong>' +
        esc(text) +
        '</strong></p><progress aria-label="Writing progress" style="width:100%;accent-color:var(--brand)" max="5" value="' +
        n +
        '"></progress>' +
        "<p>" +
        esc(detail) +
        "</p><small>A pass can take a minute or more. Cancel stops future passes. A request already sent may still finish.</small>",
    );
  }
  async function run(state) {
    if (job) return;
    job = new AbortController();
    const signal = job.signal;
    $("close").textContent = "Cancel";
    $("close").setAttribute("aria-label", "Cancel writing");
    const { brief } = state;
    try {
      if (!state.plan) {
        progress(0.4, "1 of 5 · Explore two openings", "Comparing ways to frame the decision using your evidence.");
        state.plan = withEvidence(brief, await call("plan", { brief }, signal));
      }
      signal.throwIfAborted();
      if (state.pause) {
        choose(state);
        return;
      }
      const plan = state.plan;
      if (!state.draft) {
        progress(1.4, "2 of 5 · Write the slides and speaker notes", plan.openings[plan.choice - 1]);
        state.draft = await call("draft", { brief, plan }, signal);
      }
      signal.throwIfAborted();
      state.first = inspect(state, state.draft);
      const packet = { brief, plan, draft: state.draft, checks: state.first.checks.slice(0, 60) };
      if (!state.review) {
        progress(
          2.4,
          "3 of 5 · Check the story and sources",
          state.first.p.title + " · " + state.first.p.scenes.length + " slides · " + stamp(state.first.seconds) + " estimated",
        );
        state.review = await call("review", packet, signal);
      }
      signal.throwIfAborted();
      if (state.review.fixes.length || state.first.checks.length) {
        progress(3.4, "4 of 5 · Revise and measure again", state.first.checks[0] || state.review.fixes[0].problem);
        if (!state.rewrite) state.rewrite = await call("revise", { ...packet, review: state.review }, signal);
      }
      signal.throwIfAborted();
      const latest = state.rewrite || state.draft;
      const before = inspect(state, latest);
      progress(
        4.5,
        "5 of 5 · Proofread against the original evidence",
        before.checks[0] || "Checking dates, units, thresholds and the match between slides and narration.",
      );
      state.proof = await call("proof", { brief, draft: latest, checks: before.checks.slice(0, 60) }, signal);
      signal.throwIfAborted();
      const final = proofread(state, latest, state.proof);
      if (state.rewrite || state.applied.length) state.revised = final;
      const useRevision = state.revised && state.revised.priority <= state.first.priority;
      await present(state, useRevision ? state.revised : state.first);
    } catch (e) {
      const cancelled = signal.aborted;
      show(
        cancelled ? "Writing stopped" : "Writing paused",
        "<p>" +
          esc(cancelled ? "Your inputs are still here." : e.message) +
          '</p><div class="tools"><button class="primary" id="resumeWriter">Resume</button><button id="editInput">Edit inputs</button>' +
          (state.first ? '<button id="useFirst">Inspect first draft</button>' : "") +
          "</div>",
      );
      on("resumeWriter", () => run(state));
      on("editInput", () => form({ ...brief, branded: state.branded }));
      if (state.first) on("useFirst", () => present(state, state.first));
    } finally {
      job = null;
      $("close").textContent = "×";
      $("close").setAttribute("aria-label", "Close");
    }
  }
  function list(rows) {
    return rows.length ? "<ul>" + rows.map((x) => "<li>" + esc(x) + "</li>").join("") + "</ul>" : "";
  }
  async function present(state, result) {
    const { p, checks, seconds } = result;
    const { plan, review, revised, first } = state;
    const revisedNow = result === revised;
    const other = revisedNow ? first : revised;
    const questions = [...new Set([...(review?.verify || []), ...(state.proof?.questions || [])])];
    const fixes = (review?.fixes || []).map((x) => "Slide " + x.scene + " • " + x.problem + " " + x.change);
    const status = revisedNow
      ? "Revised draft"
      : revised
        ? "First draft"
        : review && !fixes.length && !first.checks.length
          ? "Reviewed draft"
          : "First draft · revision pending";
    await Stage.prepare(p, p.scenes[0]);
    show(
      p.title,
      '<p id="draftStatus">' +
        status +
        " · " +
        p.scenes.length +
        " slides · " +
        stamp(seconds) +
        " estimated</p>" +
        '<canvas id="storyPreview" width="960" height="540" aria-label="Slide preview"></canvas>' +
        '<div class="tools"><button id="storyBack" aria-label="Previous slide">←</button><strong id="storyPosition"></strong><button id="storyNext" aria-label="Next slide">→</button></div>' +
        '<p id="readback"></p><details><summary>Evidence for this slide</summary><p id="citation" style="white-space:pre-wrap;overflow-wrap:anywhere"></p></details>' +
        '<p id="writerChecks" class="' +
        (checks.length ? "warning" : "") +
        '">' +
        (checks.length
          ? "Check before sharing"
          : "Automated checks found no issues. Verify the meaning, units and cited rows before sharing.") +
        "</p>" +
        list(checks) +
        (revised && !revisedNow
          ? "<p>Compare the revision below. Changing a slide may fix a claim but introduce a new layout issue.</p>"
          : "") +
        (questions.length ? "<strong>Questions for you</strong>" + list(questions) : "") +
        '<div class="tools"><button class="primary" id="openWritten">Open editable draft</button>' +
        (other ? '<button id="compareWritten">' + (revisedNow ? "See first draft" : "See revision") + "</button>" : "") +
        '<button id="reportWritten">Download review</button></div>' +
        '<details style="margin-top:12px"><summary>Openings and first-pass review</summary>' +
        list(plan.openings) +
        "<p>" +
        esc(review?.strongest || "Review pending") +
        "</p>" +
        list([...first.checks, ...fixes]) +
        (state.applied?.length ? "<strong>Proofreading changes in the revision</strong>" + list(state.applied) : "") +
        '<div class="tools"><button id="pickAngle">Try another opening</button><button id="editInput">Edit inputs</button></div></details>',
    );
    let i = 0;
    const timeline = Project.timeline(p);
    function paint() {
      const s = p.scenes[i];
      $("storyPosition").textContent = String(i + 1) + " / " + p.scenes.length;
      $("storyBack").disabled = !i;
      $("storyNext").disabled = i === p.scenes.length - 1;
      $("readback").textContent = s.say;
      $("citation").textContent = s.source;
      $("storyPreview").setAttribute("aria-label", s.title);
      Stage.draw($("storyPreview"), Stage.plan(p, s), timeline.scenes[i]);
    }
    on("storyBack", () => {
      i--;
      paint();
    });
    on("storyNext", () => {
      i++;
      paint();
    });
    on("editInput", () => form({ ...state.brief, branded: state.branded }));
    on("pickAngle", () => choose(state));
    if (other) on("compareWritten", () => present(state, other));
    on("reportWritten", () =>
      download(
        [
          p.title,
          status,
          label,
          "Estimated " + seconds + " seconds",
          "Opening options",
          ...plan.openings,
          "First-pass concerns",
          ...first.checks,
          ...fixes,
          ...((state.applied || []).length ? ["Proofreading changes in the revision", ...state.applied] : []),
          "This draft",
          ...checks,
          "Verify",
          ...questions,
          "Source rows",
          ...Project.lines(state.brief.facts).map((text, j) => "[" + (j + 1) + "] " + text),
        ].join("\n\n"),
        "Draft review.txt",
      ),
    );
    on("openWritten", () => {
      if (!allowReplace()) return;
      const next = Project.read(p);
      if (!revisedNow)
        for (const f of review?.fixes || [])
          (next.scenes[f.scene - 1] || next.scenes[0]).notes.push({ text: f.problem + " " + f.change, done: false, at: 0 });
      for (const q of questions) next.scenes[0].notes.push({ text: "Verify • " + q, done: false, at: 0 });
      history.replaceState(null, "", "/studio/");
      replace(next, true);
      notice("Editable draft. Check Review, add narration and save a revision.");
    });
    state.opened = result;
    paint();
    $("modal").scrollTop = 0;
  }
  on("assist", () => {
    show(
      "Writing tools",
      '<button class="choice" id="writerStart">Draft with ' +
        model +
        "<small>Start from source notes and compare two openings.</small></button>" +
        '<button class="choice" id="rewriteScene">Rewrite this slide<small>Preview the text and source before asking for changes.</small></button>' +
        (currentRun
          ? '<button class="choice" id="lastWriter">Return to this tab’s last draft<small>Resume writing or compare the drafts.</small></button>'
          : "") +
        '<button class="choice" id="manualWrite">Copy a drafting prompt<small>Use another approved writing tool.</small></button><button class="choice" id="manualReview">Copy a review prompt</button>',
    );
    on("writerStart", () => form());
    on("rewriteScene", () => rewriteScene(label, call));
    on("manualWrite", () => writing(false));
    on("manualReview", () => writing(true));
    if (currentRun) on("lastWriter", () => (currentRun.opened ? present(currentRun, currentRun.opened) : run(currentRun)));
  });
  const query = new URLSearchParams(location.search);
  if (query.has("write") && !query.has("source") && !query.has("new")) form();
})();

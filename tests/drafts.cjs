const test = require("node:test");
const assert = require("node:assert/strict");
const Drafts = require("../library/assets/drafts.js");
const Project = require("../project.js");
const spec = { audience: "Leads", decision: "Test a change", facts: "Log. 42 minutes.\n\nGoal. 25 minutes.", target: 45 };
const scene = {
  layout: "cover",
  headline: "The queue",
  lines: ["A wait of 42 minutes"],
  spoken: ["The wait was 42 minutes."],
  value: "",
  chart: [],
  refs: [1],
};
const draft = (x) => ({
  title: "The dock",
  slides: [
    x,
    {
      ...scene,
      layout: "decision",
      headline: "Request the trial",
      lines: ["Aim for 25 minutes"],
      spoken: ["Can we aim for 25 minutes?"],
      refs: [2],
    },
  ],
});
test("source rows are mapped by Studio, and unused chart entries are dropped", () => {
  const result = Drafts.convert(spec, draft({ ...scene, chart: [{ label: "Elsewhere", number: "72" }] }));
  const p = Project.read(result.project);
  assert.equal(p.scenes[0].source, "[1] Log. 42 minutes.");
  assert.equal(p.scenes[0].data, "");
  assert.equal(result.checks.length, 0);
  assert.equal(p.scenes[1].source, "[2] Goal. 25 minutes.");
});
test("a wrong reference or extra percentage is a review note", () => {
  const out = Drafts.convert(spec, draft({ ...scene, spoken: ["We expect 25%."], refs: [1, 9] }));
  assert.match(out.checks.join(" "), /25%/);
  assert.match(out.checks.join(" "), /9/);
  assert.equal(out.project.scenes[0].notes.length, 2);
});
test("steps use distinct screen and narration lines", () => {
  const raw = draft(scene);
  raw.slides.splice(1, 0, { ...scene, layout: "steps", lines: ["Measure", "Report"], spoken: ["Measure it.", "Report back."] });
  const p = Project.read(Drafts.convert(spec, raw).project);
  assert.deepEqual(Project.lines(p.scenes[1].body), ["Measure", "Report"]);
  assert.equal(p.scenes[1].say, "Measure it.\nReport back.");
});
test("a limit may be rephrased, but equality must stay on the correct side", () => {
  const goal = { ...spec, facts: "Target. At most 25 minutes.\nKeep existing staff." };
  const slide = { ...scene, lines: ["25 minutes or less"], spoken: ["We need to be under 25 minutes."] };
  assert.match(Drafts.convert(goal, draft(slide)).checks[0], /threshold/i);
  const ok = Drafts.convert(goal, draft({ ...slide, spoken: ["We need 25 minutes or less."] }));
  assert.equal(ok.project.scenes[0].notes.length, 0);
});
test("the tool flags precision and frequency claims that go beyond observations", () => {
  const goal = { ...spec, facts: "Three vehicles often arrive together. 42 minutes.\nGoal. 25 minutes." };
  const slide = { ...scene, headline: "Three trucks arrive every morning", spoken: ["The wait is twice as long."] };
  const result = Drafts.convert(goal, draft(slide));
  assert.match(result.checks.join(" "), /frequency/);
  assert.match(result.checks.join(" "), /ratio/);
});
test("a strict stop threshold is not a stop at the boundary", () => {
  const evidence = "Stop the pilot if on-time delivery falls below 95%. The prior baseline was 96%.";
  assert.match(Drafts.claims("Stop at 95%", evidence).join(" "), /threshold/);
  assert.deepEqual(Drafts.claims("Stop below 95%", evidence), []);
});
test("per-unit calculations need a denominator, a share alone is insufficient", () => {
  const evidence = "July shipment share was 4.2%. No August rate was provided.";
  assert.match(Drafts.claims("No shipment rate means no cost per shipment.", evidence).join(" "), /denominator/);
  assert.match(Drafts.claims("We calculated the per-shipment cost.", evidence).join(" "), /denominator/);
  assert.deepEqual(Drafts.claims("The cost per shipment was provided.", "Cost per shipment was $4."), []);
});
test("a statement explicitly declining a calculation does not report a per-unit cost", () => {
  assert.deepEqual(Drafts.claims("Volumes vary. No per-unit cost derived.", "Shipment counts are missing."), []);
});
test("a review and a later report are different events, even in the same source row", () => {
  const evidence = "Finance reviews a fresh sample in the final week and brings results to the committee in week seven.";
  const out = Drafts.claims("Finance reviews fresh sample in week seven.\nFinance reviews a sample in the final week.", evidence);
  assert.match(out.join(" "), /final week/);
  assert.match(out.join(" "), /week seven/);
  assert.deepEqual(Drafts.claims("Review in the final week. Report in week seven.", evidence), []);
  const pilot = "The team tests the update on Monday and releases it on Friday.";
  assert.match(Drafts.claims("The team tests the update on Friday.", pilot).join(" "), /monday/i);
});
test("monthly data can legitimately describe what happened each month", () => {
  assert.deepEqual(Drafts.claims("Volumes differed each month.", "The monthly report shows different shipment volumes."), []);
});
test("spoken percent and percent signs agree without losing the distinction from plain counts", () => {
  assert.deepEqual(Drafts.unmatched("We need at least 90 percent and 4.8 per cent.", "90% and 4.8%"), []);
  assert.deepEqual(Drafts.unmatched("4.8 percent", "4.8 orders"), ["4.8%"]);
  assert.match(Drafts.claims("Stop at 95 percent", "Stop below 95%").join(" "), /threshold/);
  assert.deepEqual(Drafts.unmatched("4.8 percentage points", "4.8%"), ["4.8"]);
});
test("a generated beat immediately restated in full is voiced only once", () => {
  const lines = [
    "The team cannot tell who has replied.",
    "The team cannot tell who has replied, and the queue is growing.",
    "Ask the support lead.",
    "Ask the support lead.",
  ];
  const out = Drafts.convert(spec, draft({ ...scene, spoken: lines }));
  assert.equal(out.project.scenes[0].say, "The team cannot tell who has replied, and the queue is growing.\nAsk the support lead.");
  const contrast = Drafts.convert(spec, draft({ ...scene, spoken: ["Keep the order.", "Keep the order on hold."] }));
  assert.equal(contrast.project.scenes[0].say, "Keep the order.\nKeep the order on hold.");
});

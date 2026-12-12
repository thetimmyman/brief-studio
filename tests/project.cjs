const test = require("node:test"),
  assert = require("node:assert/strict");
const studio = require("../project.js");
const example = require("../sample.json");
test("scene IDs survive reorder, duplicate IDs fail, and changed speech cannot reuse old audio", () => {
  const p = studio.read(example);
  const s = p.scenes[0];
  s.audio = { text: s.say, data: "data:audio/wav;base64,QUJD", seconds: 8, cues: [0, 4] };
  assert.equal(studio.voice(s), "ready");
  s.title = "New headline";
  p.scenes.reverse();
  assert.equal(studio.voice(studio.read(p).scenes.at(-1)), "ready");
  s.say += " Change.";
  assert.equal(studio.voice(s), "stale");
  assert.throws(() => studio.read({ ...p, scenes: [s, s] }), /unique/);
});
test("timing uses integer frames, rejects stale sound, and feeds motion cues", () => {
  const p = studio.read(example);
  assert.throws(() => studio.timeline(p, true), /opening/);
  p.scenes = p.scenes.slice(0, 2);
  for (const s of p.scenes) s.audio = { text: s.say, seconds: 7.01, cues: [0.2, 3.1] };
  const t = studio.timeline(p, true);
  assert.equal(t.scenes[1].frame, 223);
  assert.equal(t.scenes[1].cues.b1, 3.1);
  assert.equal(t.total, 446 / 30);
  p.scenes[1].say = "Revised";
  assert.throws(() => studio.timeline(p, true), /stale/);
});
test("chart rejects a blank number, missing labels, negatives and zero range", () => {
  for (const bad of ["a,2\nb,", ",2\nb,3", "a,-1\nb,2", "a,0\nb,0"]) assert.throws(() => studio.series(bad), /chart/);
  assert.deepEqual(studio.series("A,42\nB,25"), [
    ["A", 42],
    ["B", 25],
  ]);
});
test("local brand assets survive a round trip, external files are refused", () => {
  const style = { version: 1, name: "Example", accent: "#cc4400", logo: "data:image/png;base64,QUJD", background: "" };
  assert.deepEqual(studio.read({ ...example, style }).style, style);
  assert.throws(() => studio.read({ ...example, style: { ...style, logo: "https://invalid.invalid" } }), /embedded/);
  assert.throws(() => studio.read({ ...example, style: { ...style, accent: "red" } }), /accent/);
});
test("a manual cue sheet must match the lines, fall inside the recording and run forward", () => {
  const s = studio.read(example).scenes[0];
  s.audio = { text: s.say, data: "data:audio/wav;base64,QUJD", seconds: 8, cues: [] };
  assert.deepEqual(studio.cues(s, [0.1, 4]), [0.1, 4]);
  for (const marks of [[0], [2, 1], [0, 8], [0, NaN], [-1, 4]]) assert.throws(() => studio.cues(s, marks), /cue/);
});
test("large chart labels are grouped without changing values or rounding small decimals", () => {
  const pairs = studio.series("Week A,15000\nWeek B,2500");
  assert.equal(studio.chartFormat(pairs), "#,##0");
  assert.equal(studio.chartValue(pairs[0][1]), "15,000");
  assert.equal(pairs[0][1], 15000);
  assert.equal(studio.chartValue(1234.56789), "1,234.56789");
  assert.equal(studio.chartValue(0.00000001), "0.00000001");
  assert.equal(studio.chartFormat(studio.series("A,1000.5\nB,0.00000001")), "#,##0.########");
});

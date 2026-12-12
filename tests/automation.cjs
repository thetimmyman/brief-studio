const fs = require("node:fs"),
  path = require("node:path"),
  assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
fs.mkdirSync("dist/proof", { recursive: true });
const out = fs.mkdtempSync("dist/proof/adaptor-");
const run = (...args) =>
  execFileSync(process.execPath, ["render.cjs", "dist/Brief Studio.html", ...args], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
const sample = JSON.parse(fs.readFileSync("sample.json"));
const first = path.join(out, "draft.zip");
const input = path.join(out, "brief.json");
fs.writeFileSync(input, JSON.stringify(sample));
assert.match(run(input, first, "--review"), /Saved/);
assert.ok(fs.statSync(first).size > 10000);
assert.throws(() => run(input, first), /already exists/);
assert.throws(() => run(input, path.join(out, "film.zip")), /narration|Voice/);
console.log("Automation checks passed");

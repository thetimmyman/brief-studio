const test = require("node:test");
const assert = require("node:assert/strict");
const Evidence = require("../evidence.js");
const scene = (fields) => ({ layout: "steps", title: "", body: "", source: "", say: "", value: "", data: "", ...fields });
const flags = (fields) => Evidence.review(scene(fields)).join("\n");
test("a change in the leading option belongs in the review for a one-direction chart", () => {
  const sample = {
    layout: "chart",
    title: "Time advantage",
    body: "Lead in minutes",
    data: "Early,14\nLate,22",
    say: "East leads by 14 minutes. Later, West leads by 22 minutes.",
    source: "East leads by 14 minutes in the morning. West leads by 22 minutes in the afternoon.",
  };
  assert.match(flags(sample), /lead changes/i);
  assert.equal(flags({ ...sample, layout: "steps" }), "");
  assert.equal(
    flags({
      ...sample,
      say: "East leads by 14 minutes and then by 22 minutes.",
      source: "East leads by 14 minutes in the morning. East still leads by 22 minutes in the afternoon.",
    }),
    "",
  );
  assert.equal(
    flags({
      ...sample,
      say: "The site leads discussed the morning.",
      source: "The site leads reported arrival times. The regional leads checked the totals.",
    }),
    "",
  );
});
test("an item that changes from a loss to a gain needs a labeled comparison", () => {
  assert.match(
    flags({ layout: "chart", data: "May,2\nJune,7", source: "May had a loss of $2. June had a gain of $7." }),
    /direction/i,
  );
  assert.equal(
    flags({ layout: "chart", data: "May,2\nJune,7", source: "May had a loss of $2. June had a loss of $7." }),
    "",
  );
});
test("approximate numbers keep their qualifiers in each channel", () => {
  const x = {
    source: "[2] The count was about 860. The rate was just over 62%.",
    body: "About 860 units",
    say: "The rate was 62 percent.",
  };
  assert.match(flags(x), /narration.*just over 62%/i);
  assert.equal(flags({ ...x, say: "The rate was just over 62 percent." }), "");
  assert.match(flags({ ...x, body: "860 units", say: "Roughly 860 units." }), /screen.*about 860/i);
  const changed = flags({ ...x, body: "8600 units", say: "The rate was just over 62 percent." });
  assert.doesNotMatch(changed, /qualifier/);
  assert.match(changed, /figures.*8600/);
  assert.equal(
    flags({
      source: "About $1,700 of labor.",
      layout: "metric",
      value: "$1,700",
      body: "Approximate labor cost",
      say: "Labor was roughly $1,700.",
    }),
    "",
  );
  assert.match(flags({ source: "Just over $3,600 came in.", say: "We collected about $3,600." }), /just over \$3,600/i);
  assert.equal(
    flags({ source: "[1] About 24 orders were late. Exactly 24 orders were damaged.", say: "24 were damaged." }),
    "",
  );
});
test("the denominator of a share must travel with it", () => {
  const x = {
    source: "The target is 66% of the remaining units.",
    body: "66% of the remaining units",
    say: "We need 66% of units.",
  };
  assert.match(flags(x), /narration.*remaining/i);
  assert.equal(flags({ ...x, say: "We need 66 percent of what is left." }), "");
  assert.equal(flags({ ...x, source: "Receipts reached 66%.", say: "Receipts reached 66%." }), "");
});
test("manual edits rerun the same strict thresholds as drafts without treating source IDs as numbers", () => {
  const x = { source: "[4] Stop if reliability falls below 98%.", say: "Stop at 98%." };
  assert.match(flags(x), /threshold/);
  assert.equal(flags({ ...x, say: "Stop if reliability falls below 98 percent." }), "");
  assert.deepEqual(Evidence.unmatched("Show 4 days.", Evidence.citations(x.source)), ["4"]);
  assert.deepEqual(Evidence.unmatched("1-year lag", "One-year lag"), []);
  assert.deepEqual(Evidence.unmatched("1 customer", "One-year lag"), ["1"]);
});
test("rechecking a scene does not mutate the source, speech or notes", () => {
  const s = Object.freeze(scene({ source: "Estimate. Around 32 items.", body: "32 items", say: "32 items" }));
  const copy = structuredClone(s);
  assert.equal(Evidence.review(s).length, 2);
  assert.deepEqual(s, copy);
});
test("a compact currency label may repeat an exact bar value without changing its scale", () => {
  assert.deepEqual(
    Evidence.unmatched("£14.5k in bills, $8K received, €1.2m expected", "£14,500, $8,000 and €1,200,000"),
    [],
  );
  assert.deepEqual(Evidence.unmatched("$8k", "$8"), ["$8000"]);
  assert.deepEqual(Evidence.unmatched("8k", "$8,000"), ["8"]);
  assert.deepEqual(Evidence.unmatched("$0.25k", "$250"), []);
});
test("a citation index cannot justify a changed chart and its labels are also checked", () => {
  const x = { source: "[7] Log. Counts were 8 and 24.", layout: "chart", data: "Earlier,7\nLater,24" };
  assert.match(flags(x), /figures.*7/);
  assert.equal(flags({ ...x, data: "Earlier,8\nLater,24" }), "");
  assert.match(flags({ ...x, data: "2024,8\n2026,24" }), /figures.*2024/);
  assert.equal(flags({ ...x, source: "Summary from the team" }), "");
});
test("manual edits to the script are checked against detailed numbered source rows", () => {
  const x = { source: "[7] Early returns were 4.5% of sales.", say: "Returns reached 45%." };
  assert.match(flags(x), /figures.*45%/);
  assert.equal(flags({ ...x, say: "Returns were 4.5 percent of sales." }), "");
});

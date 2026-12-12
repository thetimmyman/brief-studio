/* Convert model text into a new project. Source excerpts always come from the author. */
const Drafts = (() => {
  const clean = (v) => v.trim().replace(/\s+/g, " ");
  const join = (lines) => lines.map(clean).filter(Boolean).join("\n");
  // Remove only an adjacent verbatim repeat or the same complete clause followed by a conjunction.
  function spoken(beats) {
    const result = [];
    for (const line of beats.map(clean).filter(Boolean)) {
      const previous = result.at(-1);
      if (previous === line) continue;
      const clause = previous?.endsWith(".") ? previous.slice(0, -1) : "";
      if (clause.split(" ").length >= 5 && line.startsWith(clause) && /^, (?:and|so|but) /.test(line.slice(clause.length)))
        result.pop();
      result.push(line);
    }
    return result.join("\n");
  }
  const evidence = typeof module !== "undefined" && module.exports ? require("../../evidence.js") : Evidence;
  const { unmatched, claims } = evidence;
  function convert(brief, draft) {
    const rows = brief.facts
      .split(/\r\n?|\n/)
      .map((x) => x.trim())
      .filter(Boolean);
    const checks = [];
    const scenes = draft.slides.map((s, i) => {
      const id = "s" + String(i + 1).padStart(2, "0");
      const notes = [];
      const warn = (text) => {
        checks.push(id + " • " + text);
        notes.push({ text, at: 0, done: false });
      };
      const sources = [];
      for (const n of new Set(s.refs)) {
        if (n < 1 || n > rows.length) warn("Replace unknown source row " + n + ".");
        else sources.push({ n, text: rows[n - 1] });
      }
      const title = clean(s.headline),
        body = join(s.lines),
        say = spoken(s.spoken);
      const value = s.layout === "metric" ? clean(s.value) : "";
      const data = s.layout === "chart" ? s.chart.map((x) => clean(x.label) + "," + clean(x.number)).join("\n") : "";
      const source = sources.map((x) => "[" + x.n + "] " + x.text).join("\n");
      const candidate = { id, layout: s.layout, title, body, say, value, data, notes, source };
      for (const reason of evidence.review(candidate, brief.facts, true)) warn(reason);
      if (!say) warn("Add spoken narration.");
      if (!i && s.layout !== "cover") warn("Open with a cover.");
      if (i === draft.slides.length - 1 && s.layout !== "decision") warn("Close with a decision.");
      if (s.layout === "metric" && !/\d/.test(value)) warn("Use a sourced figure or change the layout.");
      if (i && s.layout === "cover") warn("Reserve the cover for the opening.");
      return candidate;
    });
    const project = {
      version: 1,
      theme: "Harbor",
      title: clean(draft.title),
      decision: brief.decision,
      audience: brief.audience,
      brand: "",
      scenes,
    };
    return { project, checks };
  }
  return { convert, unmatched, claims, spoken };
})();
if (typeof module !== "undefined") module.exports = Drafts;

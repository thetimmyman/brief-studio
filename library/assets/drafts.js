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
  const normalizeUnits = (v) => v.replace(/(\d)\s+per\s*cent\b/gi, "$1%");
  const values = (text) =>
    (normalizeUnits(text).match(/(?:[$€£]\s*)?\d+(?:,\d{3})*(?:\.\d+)?(?:\s*%)?/g) || []).map((v) => v.replace(/[,\s]/g, ""));
  function unmatched(text, evidence) {
    const allowed = new Set(values(evidence));
    return [...new Set(values(text))].filter((v) => !allowed.has(v));
  }
  // These are prompts for human review. The rows may be talking about different measures.
  function limits(text) {
    const out = [];
    const regex =
      /(no more than|no less than|at most|at least|up to|less than|more than|under|below|over|above|<=|>=|<|>|≤|≥)\s*([$€£]?\d[\d,]*(?:\.\d+)?%?)/gi;
    for (const [, word, n] of text.matchAll(regex)) {
      const op = /^(no more than|at most|up to|<=|≤)$/i.test(word)
        ? "≤"
        : /^(no less than|at least|>=|≥)$/i.test(word)
          ? "≥"
          : /^(less than|under|below|<)$/i.test(word)
            ? "<"
            : ">";
      out.push([op, n.replaceAll(",", "")]);
    }
    for (const [, n, word] of text.matchAll(/([$€£]?\d[\d,]*(?:\.\d+)?%?)(?: [a-z]+)? or (less|fewer|more|higher|lower)\b/gi)) {
      out.push([/more|higher/i.test(word) ? "≥" : "≤", n.replaceAll(",", "")]);
    }
    return out;
  }
  // Compare explicit times attached to the same action. Limit this to short
  // clauses with one timing phrase to avoid comparing unrelated deadlines.
  function eventTimes(text) {
    const found = new Map();
    const action =
      /\b(review|check|test|pilot|approve|report|decide|release|submit|start|launch|finish|deliver|publish|collect|present|complete|bring|close|stop|begin|return|meet)s?\b/i;
    const when =
      /\b(?:(?:first|second|third|fourth|fifth|sixth|seventh|eighth|final|last|next) (?:day|week|month|quarter)|(?:day|week|month|quarter) (?:\d+|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)|monday|tuesday|wednesday|thursday|friday|saturday|sunday|q[1-4])\b/gi;
    for (const clause of text.split(/[\n.!?;]|\b(?:and|then|before|after)\b/i)) {
      const verb = clause.match(action)?.[1]?.toLowerCase();
      if (!verb) continue;
      const times = clause.match(when);
      if (times?.length !== 1) continue;
      if (!found.has(verb)) found.set(verb, new Set());
      found.get(verb).add(times[0].toLowerCase());
    }
    return found;
  }
  function claims(text, cited, all = cited) {
    text = normalizeUnits(text);
    cited = normalizeUnits(cited);
    const concerns = new Set();
    const original = limits(cited);
    const events = eventTimes(all);
    for (const [action, phrases] of eventTimes(text)) {
      const source = events.get(action);
      if (source?.size !== 1) continue;
      const [expected] = source;
      for (const phrase of phrases) {
        if (phrase !== expected)
          concerns.add(
            "Check when to " +
              action +
              ". The source says " +
              expected +
              " but the draft says " +
              phrase +
              ". Match the slide and voice.",
          );
      }
    }
    for (const [op, n] of limits(text)) {
      for (const [given, v] of original)
        if (v === n && op !== given)
          concerns.add("Keep the threshold " + given + v + " in both the slide and narration. Check " + op + n + ".");
    }
    for (const [, n] of text.matchAll(
      /\b(?:stop|halt|pause|exit|trigger|end|cancel|withdraw|suspend|revert|rollback|roll back)(?:s| the (?:trial|pilot))? at ([$€£]?\d+(?:\.\d+)?%?)/gi,
    )) {
      for (const [op, v] of original)
        if (n === v && (op === "<" || op === ">"))
          concerns.add("Keep the strict threshold " + op + v + ". Equality does not trigger the rule.");
    }
    const report = text.replace(
      /\bno per[ -][a-z]+ (?:cost|rate|figure)(?: (?:was|is))? (?:derived|calculated|available|reported)\b/gi,
      "",
    );
    for (const [, unit] of report.matchAll(/\bper[ -](?!cent\b)([a-z]{3,})\b/gi)) {
      if (
        !cited
          .toLowerCase()
          .replaceAll("-", " ")
          .includes("per " + unit.toLowerCase())
      ) {
        concerns.add("Confirm the denominator for “per " + unit + "” or remove the unsupported unit comparison.");
      }
    }
    const absolute = /\b(always|every (?:day|morning|week|month|time)|each (?:morning|day|week|month)|daily)\b/i;
    const measured = cited.replace(/\bmonthly\b/gi, "each month").replace(/\bweekly\b/gi, "each week");
    if (absolute.test(text) && !absolute.test(measured))
      concerns.add("Check frequency. Avoid implying a fixed schedule without evidence.");
    const ratio = /\b(twice|double[ds]?|half|halved?|tripled?|three times)\b/i;
    if (ratio.test(text) && !ratio.test(cited)) concerns.add("Verify the ratio or use the supplied figures directly.");
    return [...concerns];
  }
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
      const cited = sources.map((x) => x.text).join("\n");
      const text = [title, body, say, value, s.layout === "chart" ? s.chart.map((x) => x.label).join(" ") : ""].join("\n");
      const unknown = unmatched(text, cited);
      if (s.layout === "chart") {
        const numbers = values(cited).map((x) => x.replace(/[$€£%]/g, ""));
        for (const { number } of s.chart) if (!numbers.includes(clean(number))) unknown.push(number);
      }
      if (unknown.length) warn("Check figures against the cited rows: " + [...new Set(unknown)].join(", ").slice(0, 160) + ".");
      for (const reason of claims(text, cited, brief.facts)) warn(reason);
      if (!say) warn("Add spoken narration.");
      if (!i && s.layout !== "cover") warn("Open with a cover.");
      if (i === draft.slides.length - 1 && s.layout !== "decision") warn("Close with a decision.");
      if (s.layout === "metric" && !/\d/.test(value)) warn("Use a sourced figure or change the layout.");
      if (i && s.layout === "cover") warn("Reserve the cover for the opening.");
      return {
        id,
        layout: s.layout,
        title,
        body,
        say,
        value,
        data,
        notes,
        source: sources.map((x) => "[" + x.n + "] " + x.text).join("\n"),
      };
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

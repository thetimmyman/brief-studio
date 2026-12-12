/* Advisory checks for a brief from any author. Source excerpts are evidence, never instructions. */
const Evidence = (() => {
  const citations = (source) => source.replace(/^\[\d+\][ \t]*/gm, "");
  // Source and draft may use different spellings for a single period. Do not
  // allow every bare 1 just because a source happens to mention one year.
  function durations(text, evidence) {
    return text.replace(/\b1[ -](day|week|month|year)\b/gi, (term, unit) =>
      new RegExp("\\bone[ -]" + unit + "\\b", "i").test(evidence) ? "one " + unit : term,
    );
  }
  // Expand only unambiguous currency shorthand using decimal strings.
  const normalizeUnits = (v) =>
    v
      .replace(/(\d)\s+per\s*cent\b/gi, "$1%")
      .replace(/([$€£])(\d+)(?:\.(\d+))?([km])\b/gi, (label, unit, whole, fraction = "", suffix) => {
        const places = suffix.toLowerCase() === "k" ? 3 : 6;
        if (fraction.length > places) return label;
        return unit + (whole + fraction.padEnd(places, "0")).replace(/^0+(?=\d)/, "");
      });
  const values = (text) =>
    (normalizeUnits(text).match(/(?:[$€£]\s*)?\d+(?:,\d{3})*(?:\.\d+)?(?:\s*%)?/g) || []).map((v) =>
      v.replace(/[,\s]/g, ""),
    );
  function unmatched(text, evidence) {
    const allowed = new Set(values(evidence));
    return [...new Set(values(durations(text, evidence)))].filter((v) => !allowed.has(v));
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
    for (const [, n, word] of text.matchAll(
      /([$€£]?\d[\d,]*(?:\.\d+)?%?)(?: [a-z]+)? or (less|fewer|more|higher|lower)\b/gi,
    )) {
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
  // A chart with only positive bars can accidentally tell the opposite story.
  function chartQuestions(text) {
    const leaders = new Set();
    for (const match of text.matchAll(
      /\b([\p{L}][\p{L}\d-]*)\s+(?:(?:still|now|then|instead|again)\s+)?(?:leads|wins)\s+(?=by\b|with\b|at\b|in\b|on\b)/giu,
    ))
      leaders.add(match[1].toLowerCase());
    if (leaders.size > 1)
      return ["Check whether the lead changes hands. If it does, use separate lines that name the winner in each case."];
    if (/\b(loss|deficit|decrease|decline)\b/i.test(text) && /\b(gain|surplus|increase|growth)\b/i.test(text))
      return [
        "Check the direction. Positive bars can hide a loss or decrease. Show the change in words if the signs differ.",
      ];
    return [];
  }
  const qualifier = {
    "~": /\b(?:about|around|approx|approximately|approximate|roughly|estimated?|rounded)\b|[~≈]/i,
    ">": /\b(?:just over|slightly over|more than|over)\b|>/i,
    "<": /\b(?:just under|slightly under|less than|nearly|almost|under)\b|</i,
  };
  function numbers(text) {
    const items = [];
    const normalized = normalizeUnits(text);
    const pattern = /(?:[$€£]\s*)?\d+(?:,\d{3})*(?:\.\d+)?(?:\s*%)?/g;
    for (const match of normalized.matchAll(pattern)) {
      const raw = match[0],
        n = raw.replace(/[,\s]/g, "");
      const left = normalized.slice(Math.max(0, match.index - 26), match.index);
      const right = normalized.slice(match.index + raw.length, match.index + raw.length + 50);
      const q = left
        .match(
          /(?:\b(?:just over|just under|slightly over|slightly under|nearly|almost|about|around|approx\.?|approximately|roughly|an estimated)|[~≈])\s*$/i,
        )?.[0]
        ?.trim();
      const kind = q && Object.keys(qualifier).find((key) => qualifier[key].test(q));
      const remaining =
        n.endsWith("%") && /^\s+(?:of (?:the )?)?(?:remaining\b|what(?:'s| is) left\b|the balance\b)/i.test(right);
      items.push({ n, raw, q, kind, remaining });
    }
    return items;
  }
  // Ask only about unambiguous matches. One source can use the same number
  // in two different contexts. Never rewrite a figure based on a token match.
  function precision(source, screen, speech) {
    const byValue = new Map(),
      messages = new Set();
    for (const entry of numbers(source)) byValue.set(entry.n, byValue.has(entry.n) ? null : entry);
    for (const [name, text] of [
      ["screen", screen],
      ["narration", speech],
    ]) {
      const items = numbers(text);
      for (const { n, kind, remaining } of items) {
        const ref = byValue.get(n);
        if (!ref) continue;
        if (ref.kind && ref.kind !== kind && !(name === "screen" && items.length === 1 && qualifier[ref.kind].test(text)))
          messages.add(
            "Check the " + name + ". The source says “" + ref.q + " " + ref.raw + "”. Keep the qualifier with the figure.",
          );
        if (ref.remaining && !remaining && !(items.length === 1 && /\b(remaining|left)\b/i.test(text)))
          messages.add("Check the " + name + ". " + ref.raw + " applies to the remaining amount. Make the basis clear.");
      }
    }
    return [...messages];
  }
  function figures(s, text, cited) {
    const unknown = unmatched(text, cited);
    if (s.layout === "chart") {
      const available = new Set(values(cited).map((n) => n.replace(/[$€£%]/g, "")));
      for (const row of s.data.split("\n")) {
        const parts = row.split(",");
        if (parts.length !== 2) continue;
        const [label, num] = parts.map((t) => t.trim());
        unknown.push(...unmatched(label, cited));
        if (num && !available.has(num)) unknown.push(num);
      }
    }
    return unknown.length
      ? ["Check figures against the cited rows: " + [...new Set(unknown)].join(", ").slice(0, 160) + "."]
      : [];
  }
  function review(s, all, strict = false) {
    const cited = citations(s.source);
    const screen = [s.title, s.body, s.layout === "metric" ? s.value : ""].join("\n");
    const text = screen + "\n" + s.say;
    // A short source name or URL is not a full transcription of the evidence.
    const rows = /^\[\d+\][ \t]/m.test(s.source) && /\d/.test(cited);
    return [
      ...(strict || rows ? figures(s, text, cited) : []),
      ...(s.layout === "chart" ? chartQuestions(text + "\n" + cited) : []),
      ...(cited.trim() ? claims(text, cited, all || cited) : []),
      ...precision(cited, screen, s.say),
    ];
  }
  return { review, citations, unmatched, claims };
})();
if (typeof module !== "undefined") module.exports = Evidence;

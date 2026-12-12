const Project = (() => {
  const layouts = { cover: "Cover", metric: "Key figure", chart: "Bar chart", steps: "Sequence", decision: "Decision", image: "Exhibit" };
  const themes = {
    Harbor: ["#0b2139", "#ffb45e", "#f3f6fa", "#0e2943", "#006c77"],
    Pine: ["#10362f", "#c4ee9b", "#f6f6ec", "#163832", "#17634d"],
    Ink: ["#251d42", "#e1c7ff", "#f8f6fc", "#221939", "#6840b0"],
  };
  function style(r) {
    if (r?.version !== 1 || typeof r.name !== "string" || !r.name.trim()) throw Error("Choose a valid Brief Studio style.");
    if (!/^#[a-f\d]{6}$/i.test(r.accent)) throw Error("Invalid accent color.");
    for (const file of [r.logo, r.background])
      if (typeof file !== "string" || (file && !/^data:image\/(jpeg|png);base64,[A-Za-z0-9+/]+=*$/.test(file)))
        throw Error("Style images must be embedded PNG or JPEG.");
    return { version: 1, name: r.name, accent: r.accent, logo: r.logo, background: r.background };
  }
  function read(raw) {
    if (raw?.version !== 1) throw Error("Expected a Brief Studio v1 project. Keep newer files intact and upgrade the editor.");
    const ids = new Set();
    const str = (v) => {
      if (typeof v !== "string" || /[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(v)) throw Error("Expected plain text");
      return v;
    };
    const fields = (o, names) => Object.fromEntries(names.split(" ").map((k) => [k, str(o[k] ?? "")]));
    if (!Array.isArray(raw.scenes) || !raw.scenes.length || raw.scenes.length > 60) throw Error("Use 1 to 60 scenes.");
    const p = { version: 1, ...fields(raw, "title audience decision brand theme") };
    if (!Object.hasOwn(themes, p.theme)) throw Error("Choose a valid theme.");
    if (raw.style) p.style = style(raw.style);
    p.scenes = raw.scenes.map((r) => {
      const s = fields(r, "id layout title body say value data source");
      if (!/^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/.test(s.id) || ids.has(s.id)) throw Error("Each scene needs a unique ID starting with a letter.");
      ids.add(s.id);
      if (!Object.hasOwn(layouts, s.layout)) throw Error("Unknown layout in " + s.id);
      if (r.image) {
        if (!/^data:image\/(jpeg|png);base64,[A-Za-z0-9+/]+=*$/.test(str(r.image))) throw Error("Use embedded JPEG or PNG images.");
        s.image = r.image;
      }
      if (r.audio) {
        const { text, data, seconds, cues: marks, provider } = r.audio;
        if (
          !/^data:audio\/[\w.+-]+;base64,[A-Za-z0-9+/]+=*$/.test(str(data)) ||
          !Number.isFinite(seconds) ||
          seconds <= 0 ||
          seconds > 180 ||
          !Array.isArray(marks)
        )
          throw Error("Invalid audio timing in " + s.id);
        s.audio = { text: str(text), data, seconds, cues: marks, provider: str(provider ?? "Imported") };
        if (marks.length) cues(s, marks);
      }
      s.notes = (r.notes ?? []).map((n) => ({
        text: str(n.text),
        done: n.done === true,
        at: Number.isFinite(n.at) ? Math.max(0, n.at) : 0,
      }));
      return s;
    });
    return p;
  }
  const lines = (text) =>
    text
      .split(/\r?\n/)
      .map((t) => t.trim())
      .filter(Boolean);
  const voice = (s) => (!s.audio ? "missing" : s.audio.text === s.say ? "ready" : "stale");
  function cues(s, marks) {
    if (
      !s.audio ||
      marks.length !== lines(s.audio.text).length ||
      marks.some((x, i) => !Number.isFinite(x) || x < 0 || x >= s.audio.seconds || (i && x <= marks[i - 1]))
    )
      throw Error("Use one cue per spoken line, in order, before the recording ends.");
    return marks;
  }
  function series(data) {
    const pairs = lines(data).map((v) => v.split(",").map((a) => a.trim()));
    if (
      pairs.length < 2 ||
      pairs.length > 4 ||
      pairs.some(([k, n, ...rest]) => !k || rest.length || !/^\d+(\.\d+)?$/.test(n) || n.length > 10) ||
      !pairs.some(([, n]) => Number(n) > 0)
    )
      throw Error("Use 2 to 4 chart rows, each with a label, comma and nonnegative number. Include at least one positive value.");
    return pairs.map(([k, n]) => [k, Number(n)]);
  }
  // Chart rows allow a maximum of ten characters including zero and the decimal point.
  const chartValue = new Intl.NumberFormat("en-US", { maximumFractionDigits: 8 }).format;
  function chartFormat(pairs) {
    if (!pairs.some(([, value]) => value >= 1000)) return "General";
    return pairs.every(([, value]) => Number.isInteger(value)) ? "#,##0" : "#,##0.########";
  }
  function timeline(p, strict = false) {
    let frame = 0;
    const scenes = p.scenes.map((s) => {
      const ready = voice(s) === "ready";
      if (strict && (!ready || !s.say.trim())) throw Error(s.id + " needs narration (" + voice(s) + ").");
      const beats = lines(s.say),
        words = beats.map((t) => t.split(/\s+/).length);
      const total = words.reduce((a, b) => a + b, 0) || 1;
      const length = ready ? s.audio.seconds : Math.max(4, total / 2.65 + 0.36 * beats.length);
      const frames = Math.ceil((length + 0.4) * 30);
      const cues = { end: length };
      let n = 0;
      beats.forEach((t, i) => {
        cues["b" + i] = (ready ? s.audio.cues[i] : undefined) ?? (n / total) * length;
        n += words[i];
      });
      const scene = {
        id: s.id,
        frame,
        start: frame / 30,
        frames,
        dur: frames / 30,
        cues,
        estimated: !ready,
        beats: beats.map((text, i) => ({ text, start: cues["b" + i], end: cues["b" + (i + 1)] ?? length })),
      };
      frame += frames;
      return scene;
    });
    return { title: p.title, fps: 30, total: frame / 30, frames: frame, scenes };
  }
  function script(p) {
    return { title: p.title, scenes: p.scenes.map((s) => ({ id: s.id, beats: lines(s.say).map((say) => ({ say, gap: 0.38 })) })) };
  }
  return { cues, style, timeline, series, chartValue, chartFormat, script, read, voice, lines, layouts, themes };
})();
if (typeof module !== "undefined") module.exports = Project;

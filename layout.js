/* Shared positions are in 1280 × 720 CSS pixels. The video samples the same scene at 1.5×. */
const Stage = (() => {
  const measure = document.createElement("canvas").getContext("2d");
  const clamp = (t) => Math.min(1, Math.max(0, t));
  const E = {
    out: (t) => 1 - (1 - t) ** 3,
    back: (t) => 1 + 2.2 * (t - 1) ** 3 + 1.2 * (t - 1) ** 2,
  };
  function font(px, bold) {
    return (bold ? "bold " : "") + px + "px Arial, sans-serif";
  }
  function wrap(copy, width, size, bold) {
    measure.font = font(size, bold);
    const rows = [];
    for (const line of Project.lines(copy)) {
      let row = "";
      for (const word of line.split(/\s+/)) {
        const longer = row ? row + " " + word : word;
        if (row && measure.measureText(longer).width > width * 0.96) {
          rows.push(row);
          row = word;
        } else row = longer;
      }
      if (row) rows.push(row);
    }
    return rows;
  }
  function plan(p, s) {
    let [navy, gold, paper, ink, teal] = Project.themes[p.theme];
    if (p.style) {
      const rgb = p.style.accent
        .slice(1)
        .match(/../g)
        .map((x) => parseInt(x, 16));
      const values = rgb.map((x) => Math.round(x * 0.48 + 255 * 0.52));
      gold = "#" + values.map((x) => x.toString(16).padStart(2, "0")).join("");
    }
    const dark = !!p.style || ["cover", "decision"].includes(s.layout);
    const bg = dark ? navy : paper,
      fg = dark ? "#ffffff" : ink,
      accent = dark ? gold : teal;
    const highlight = p.style?.accent || accent;
    const items = [],
      issues = [];
    const body = Project.lines(s.body);
    function text(role, copy, x, y, w, h, size, bold = false, color = fg, beat = 0, delay = 0) {
      if (!copy) return;
      const rows = wrap(copy, w, size, bold);
      const line = Math.ceil(size * 1.17);
      if (rows.length * line > h || rows.some((r) => measure.measureText(r).width > w * 0.98))
        issues.push("Shorten " + role.toLowerCase() + " to fit.");
      items.push({ role, copy: rows.join("\n"), rows, x, y, w, h, size, bold, color, beat, delay, line });
    }
    const split = s.layout === "cover" && s.image;
    if (p.style?.background) items.push({ image: p.style.background, x: 0, y: 0, w: 1280, h: 720, backdrop: true });
    if (p.style?.logo) items.push({ image: p.style.logo, x: 74, y: 34, w: 314, h: 48, logo: true });
    const brandLeft = p.style?.logo ? 410 : 74;
    text(
      "Brand",
      p.brand.toUpperCase(),
      brandLeft,
      48,
      (split ? 630 : 1206) - brandLeft,
      32,
      20,
      true,
      p.style ? fg : accent,
    );
    if (s.layout === "cover") {
      if (split) items.push({ image: s.image, x: 650, y: 0, w: 630, h: 720, cover: true });
      text("Title", s.title, 70, 177, split ? 548 : 1130, 270, 72, true, fg, 0, 0.05);
      text("Subtitle", s.body, 74, 485, split ? 540 : 1100, 152, 32, false, accent, 0, 0.38);
    } else if (s.layout === "decision") {
      text("Title", s.title, 70, 145, 1128, 182, 72, true, fg);
      const compact = body.length === 3;
      body.forEach((t, i) =>
        text(
          "Decision line",
          t,
          74,
          compact ? 343 + i * 103 : 365 + i * 122,
          1100,
          compact ? 88 : 106,
          compact ? 32 : 36,
          false,
          i ? fg : accent,
          i,
          0.18,
        ),
      );
      if (body.length > 3) issues.push("Use at most three decision lines.");
    } else {
      text("Title", s.title, 72, 106, 1136, 65, 48, true);
      if (s.layout === "metric") {
        if (!s.value.trim()) issues.push("Add a key figure.");
        // Keep the qualifier attached, with a floor so longer sentences still fail review.
        measure.font = font(168, true);
        const width = measure.measureText(s.value).width;
        const size = Math.max(112, Math.min(168, Math.floor((168 * 1150 * 0.95) / Math.max(1, width))));
        text(
          "Key figure",
          s.value,
          64,
          199 + (168 - size) * 0.56,
          1150,
          size === 168 ? 212 : Math.ceil(size * 1.17) + 6,
          size,
          true,
          accent,
          0,
          0.22,
        );
        text("Meaning", body[0], 74, 432, 1110, 98, 40, true, fg, 0, 0.42);
        text("Context", body.slice(1).join("\n"), 74, 548, 1100, 104, 32, false, fg, 1, 0.18);
      }
      if (s.layout === "steps") {
        if (body.length < 2 || body.length > 3) issues.push("Write two or three steps, one per line.");
        body.forEach((t, i) => {
          const y = 227 + i * 142;
          text("Step number", "0" + (i + 1), 74, y, 132, 96, 68, true, accent, i, 0.12);
          text("Step", t, 224, y + 14, 953, 100, 36, false, fg, i, 0.23);
        });
      }
      if (s.layout === "image") {
        if (!s.image) issues.push("Choose an exhibit image.");
        else items.push({ image: s.image, x: 74, y: 207, w: 1132, h: 374, cover: false });
        text("Caption", s.body, 74, 599, 1132, 72, 28);
      }
      if (s.layout === "chart") {
        text("Measure", body[0], 74, 188, 1120, 50, 32);
        try {
          const pairs = Project.series(s.data);
          if (
            pairs.some(
              ([k, v]) =>
                wrap(k, 311, 28, true).length > 1 ||
                measure.measureText(k).width > 304 ||
                measure.measureText(Project.chartValue(v)).width > 140,
            )
          )
            issues.push("Shorten chart labels or rescale values.");
          items.push({ pairs, x: 74, y: 249, w: 1120, h: 285, accent: highlight, fg, series: body[0] });
        } catch (e) {
          issues.push(e.message);
        }
        text("Implication", body.slice(1).join("\n"), 74, 562, 1120, 94, 32, true, fg, 1, 0.34);
      }
    }
    if (!s.title.trim()) issues.push("Add a headline.");
    if (!s.body.trim()) issues.push("Add supporting text.");
    if (s.title.trim().endsWith(".")) issues.push("Remove the final period from the headline.");
    if (s.image && !["cover", "image"].includes(s.layout))
      issues.push("Remove the unused picture or select Cover or Exhibit.");
    return { items, issues, bg, fg, accent: highlight };
  }
  function placement(item, img, zoom = 1) {
    if (item.backdrop) return item;
    const scale = (item.cover ? Math.max : Math.min)(item.w / img.width, item.h / img.height) * zoom;
    const w = img.width * scale,
      h = img.height * scale;
    return { x: item.x + (item.w - w) / 2, y: item.y + (item.h - h) / 2, w, h };
  }
  const images = new Map();
  async function load(s) {
    if (!s.image || images.has(s.image)) return;
    const img = new Image();
    img.src = s.image;
    await img.decode();
    images.set(s.image, img);
  }
  async function prepare(p, s) {
    await Promise.all([load(s), load({ image: p.style?.background }), load({ image: p.style?.logo })]);
  }
  function draw(canvas, scene, clock, t = Infinity) {
    const ctx = canvas.getContext("2d", { alpha: false });
    ctx.setTransform(canvas.width / 1280, 0, 0, canvas.height / 720, 0, 0);
    ctx.fillStyle = scene.bg;
    ctx.fillRect(0, 0, 1280, 720);
    const progress = (beat, delay = 0) => {
      const cue = beat === 0 ? 0 : (clock.cues["b" + beat] ?? Math.min(clock.dur * 0.55, beat * 0.85));
      return clamp((t - Math.max(0, cue - 0.15) - delay) / 0.64);
    };
    for (const o of scene.items) {
      ctx.save();
      if (o.image) {
        const img = images.get(o.image);
        if (img) {
          ctx.beginPath();
          ctx.rect(o.x, o.y, o.w, o.h);
          ctx.clip();
          const box = placement(o, img, o.cover && Number.isFinite(t) ? 1 + 0.049 * clamp(t / clock.dur) : 1);
          ctx.drawImage(img, box.x, box.y, box.w, box.h);
        }
      } else if (o.pairs) {
        const max = Math.max(...o.pairs.map((pair) => pair[1]));
        const dy = o.h / o.pairs.length;
        ctx.textBaseline = "middle";
        o.pairs.forEach(([label, value], i) => {
          const a = E.out(progress(i, 0.15)),
            w = ((626 * value) / max) * a;
          const y = o.y + (i + 0.5) * dy;
          ctx.globalAlpha = clamp(a * 3);
          ctx.font = font(28, true);
          ctx.fillStyle = o.fg;
          ctx.fillText(label, o.x, y);
          ctx.fillStyle = i === o.pairs.length - 1 ? o.accent : "#849bb4";
          ctx.fillRect(o.x + 324, y - dy * 0.25, w, dy * 0.5);
          ctx.fillStyle = o.fg;
          ctx.fillText(Project.chartValue(value), o.x + 343 + w, y);
        });
      } else {
        const a = o.role === "Brand" ? 1 : progress(o.beat, o.delay);
        ctx.globalAlpha = clamp(a * 2.5);
        ctx.translate(0, (1 - E.back(a)) * 28);
        ctx.fillStyle = o.color;
        ctx.font = font(o.size, o.bold);
        ctx.textBaseline = "alphabetic";
        o.rows.forEach((r, i) => {
          if (o.role === "Key figure" && a < 1)
            r = r.replace(/^(\D*)(\d+)(?=\s|%|$)/, (_, prefix, n) => prefix + Math.round(n * E.out(a)));
          ctx.fillText(r, o.x, o.y + o.size * 0.91 + i * o.line);
        });
      }
      ctx.restore();
    }
    if (Number.isFinite(t)) {
      ctx.fillStyle = scene.accent;
      ctx.fillRect(0, 715, 1280 * clamp(t / clock.dur), 5);
    }
  }
  function picture(o) {
    const img = images.get(o.image);
    if (!o.cover) return { ...placement(o, img), data: o.image };
    const c = document.createElement("canvas");
    c.width = o.w * 2;
    c.height = o.h * 2;
    const b = placement(o, img);
    c.getContext("2d").drawImage(img, (b.x - o.x) * 2, (b.y - o.y) * 2, b.w * 2, b.h * 2);
    return { ...o, data: c.toDataURL("image/jpeg", 0.95) };
  }
  return { plan, draw, load, prepare, picture, clear: () => images.clear() };
})();

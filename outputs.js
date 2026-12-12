const Outputs = (() => {
  const json = (x) => JSON.stringify(x, null, 2);
  const color = (c) => c.slice(1);
  const geom = (o) => ({ x: o.x / 96, y: o.y / 96, w: o.w / 96, h: o.h / 96 });
  function issueList(p) {
    const out = [];
    if (!p.title.trim()) out.push("Name the brief.");
    for (const s of p.scenes) {
      for (const msg of Stage.plan(p, s).issues) out.push(s.id + " • " + msg);
    }
    return out;
  }
  function warnings(p, evidence = true) {
    const out = [];
    if (!p.decision.trim()) out.push("State the decision or next step.");
    if (!p.audience.trim()) out.push("Identify your audience.");
    const seen = new Set();
    for (const s of p.scenes) {
      if (evidence) for (const message of Evidence.review(s)) out.push(s.id + " • " + message);
      if (!s.source.trim()) out.push(s.id + " • Check evidence and add a source.");
      if (!s.say.trim()) out.push(s.id + " • Add speaker notes.");
      if (s.notes.some((n) => !n.done)) out.push(s.id + " • Resolve open feedback.");
      if (Project.voice(s) !== "ready") out.push(s.id + " • Voice " + Project.voice(s) + ".");
      if (Project.voice(s) === "ready" && (s.say.trim().split(/\s+/).length * 60) / s.audio.seconds > 165)
        out.push(s.id + " • Listen for rushed speech.");
      if (s.audio?.seconds > 20) out.push(s.id + " • Consider splitting this long scene.");
      for (const line of Project.lines(s.say)) {
        if (seen.has(line)) out.push(s.id + " • Check repeated narration.");
        seen.add(line);
      }
    }
    return out;
  }
  function brief(p) {
    return (
      [
        "# " + p.title,
        p.brand,
        "For " + p.audience,
        "## Decision or next step",
        p.decision,
        ...p.scenes.flatMap((s) => [
          "## " + s.title,
          s.layout === "metric" ? s.value : "",
          s.body,
          s.layout === "chart"
            ? Project.lines(s.data)
                .map((x) => "- " + x.replace(",", "  "))
                .join("\n")
            : "",
          s.source ? "Source — " + s.source : "",
        ]),
      ]
        .filter(Boolean)
        .join("\n\n") + "\n"
    );
  }
  function printable(p) {
    const text = (value) => xml(value).replace(/\r?\n/g, "<br>");
    const [dark, , paper, , accent] = Project.themes[p.theme];
    const masthead = p.style
      ? '<header style="print-color-adjust:exact;-webkit-print-color-adjust:exact;background:#152434' +
        (p.style.background ? " url(" + p.style.background + ") center/cover" : "") +
        ";color:white;border-bottom:4px solid " +
        p.style.accent +
        ';padding:18px 22px;margin-bottom:24px">' +
        (p.style.logo
          ? '<img style="display:block;width:auto;max-width:52%;max-height:40px" alt="' +
            xml(p.style.name) +
            '" src="' +
            p.style.logo +
            '">'
          : xml(p.style.name)) +
        "</header>"
      : "";
    return (
      '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">' +
      "<title>" +
      xml(p.title) +
      "</title><style>body{font:16px/1.4 Arial,sans-serif;background:" +
      paper +
      ";color:" +
      dark +
      ";max-width:780px;margin:32px auto}main{background:white;padding:5%}h1{margin:8px 0 0;font-size:2em;letter-spacing:-1px}h2{font-size:1.13em;margin:0 0 .35em}b,.lead{color:" +
      accent +
      "}p{margin:.35em 0}.lead{font-size:1.2em;font-weight:bold;margin:1.1em 0}small{font-size:.82em;color:#526474}section{break-inside:avoid;border-top:1px solid #c8d4dc;padding:.85em 0}body{overflow-wrap:anywhere}table{margin:.6em 0;width:100%;border-collapse:collapse}td{padding:.2em .6em;background:" +
      paper +
      "}td+td{text-align:right;font-weight:bold}figure{margin:8px 0}img{max-width:100%;max-height:280px}@page{margin:16mm}@media print{body{margin:0;background:white;font-size:11pt}main{padding:0}}</style>" +
      "<main>" +
      masthead +
      "<b>" +
      text(p.brand) +
      "</b><h1>" +
      text(p.title) +
      "</h1><p>" +
      text(p.audience) +
      '</p><p class="lead">' +
      text(p.decision) +
      "</p>" +
      p.scenes
        .map((s) => {
          let content = "<p>" + text(s.body) + "</p>";
          if (s.layout === "metric") content = "<p><b>" + text(s.value) + "</b></p>" + content;
          if (s.layout === "chart") {
            const [units, ...rest] = Project.lines(s.body);
            content =
              "<p>" +
              text(units || "") +
              "</p><table>" +
              Project.series(s.data)
                .map(([k, n]) => "<tr><td>" + xml(k) + "</td><td>" + Project.chartValue(n) + "</td></tr>")
                .join("") +
              "</table><p>" +
              text(rest.join("\n")) +
              "</p>";
          }
          if (s.layout === "image" && s.image)
            content = '<figure><img alt="' + xml(s.title) + '" src="' + s.image + '"></figure>' + content;
          return (
            "<section><h2>" +
            text(s.title) +
            "</h2>" +
            content +
            (s.source ? "<small>" + text(s.source) + "</small>" : "") +
            "</section>"
          );
        })
        .join("") +
      "</main></html>"
    );
  }
  function xml(str) {
    return str.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" })[c]);
  }
  // PptxGenJS stores every notes paragraph in one run. Give speakers actual cues and source bullets.
  async function structure(p, raw) {
    const deck = await JSZip.loadAsync(raw);
    const books = Object.keys(deck.files)
      .filter((k) => k.endsWith(".xlsx"))
      .sort((a, b) => a.localeCompare(b, "en", { numeric: true }));
    const para = (text, bold = false) =>
      "<a:p><a:pPr>" +
      (bold ? "<a:buNone/>" : '<a:buChar char="•"/>') +
      '</a:pPr><a:r><a:rPr lang="en-US" b="' +
      Number(bold) +
      '"/><a:t>' +
      xml(text) +
      "</a:t></a:r></a:p>";
    for (const [i, s] of p.scenes.entries()) {
      const key = "ppt/notesSlides/notesSlide" + (i + 1) + ".xml";
      const notes = await deck.file(key).async("string");
      const data = [para("Notes", true), ...Project.lines(s.say).map((line) => para(line))];
      if (s.source.trim()) data.push("<a:p/><a:p/>", para("Sources", true), ...Project.lines(s.source).map((line) => para(line)));
      const match = /(<p:ph type="body"[^]*?<a:lstStyle\/>)[^]*?(<\/p:txBody>)/;
      if (!match.test(notes)) throw Error("Check the PowerPoint notes adapter.");
      deck.file(
        key,
        notes.replace(match, (_, start, end) => start + data.join("") + end),
      );
      if (s.layout === "chart") {
        const name = books.shift(),
          book = await JSZip.loadAsync(await deck.file(name).async("uint8array"));
        const path = "xl/worksheets/sheet1.xml",
          ws = await book.file(path).async("string");
        const row = Project.series(s.data).length + 3;
        const source =
          '<row r="' +
          row +
          '"><c r="A' +
          row +
          '" t="inlineStr"><is><t>Source</t></is></c>' +
          '<c r="B' +
          row +
          '" t="inlineStr"><is><t>' +
          xml(s.source) +
          "</t></is></c></row>";
        book.file(
          path,
          ws
            .replace(/<dimension ref="[^"]+"\/>/, '<dimension ref="A1:B' + row + '"/>')
            .replace("</sheetData>", () => source + "</sheetData>"),
        );
        deck.file(name, await book.generateAsync({ type: "uint8array" }));
      }
    }
    return deck.generateAsync({
      type: "blob",
      compression: "DEFLATE",
      mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    });
  }
  async function deck(p) {
    const problems = issueList(p);
    if (problems.length) throw Error(problems.join(" "));
    const ppt = new PptxGenJS();
    ppt.layout = "LAYOUT_WIDE";
    ppt.title = p.title;
    ppt.author = "Brief Studio";
    ppt.company = "";
    ppt.theme = { headFontFace: "Arial", bodyFontFace: "Arial", lang: "en-US" };
    const masters = new Set();
    for (const s of p.scenes) {
      await Stage.prepare(p, s);
      const spec = Stage.plan(p, s);
      const masterName = s.layout.toUpperCase();
      if (!masters.has(masterName)) {
        const mark = spec.items.find((o) => o.role === "Brand");
        const objects = spec.items
          .filter((o) => o.logo || o.backdrop)
          .map((o) => {
            const img = Stage.picture(o);
            return { image: { ...geom(img), data: img.data } };
          });
        if (mark)
          objects.push({
            text: {
              text: mark.copy,
              options: {
                ...geom(mark),
                objectName: "Brand",
                margin: 0,
                fontSize: 15,
                fontFace: "Arial",
                bold: true,
                color: color(mark.color),
              },
            },
          });
        ppt.defineSlideMaster({ title: masterName, background: { color: color(spec.bg) }, objects });
        masters.add(masterName);
      }
      const slide = ppt.addSlide({ masterName });
      for (const o of spec.items) {
        if (o.role === "Brand" || o.logo || o.backdrop) continue;
        if (o.image) {
          const img = Stage.picture(o);
          slide.addImage({ ...geom(img), data: img.data, altText: s.title });
        } else if (o.pairs) {
          const reversed = o.pairs.slice().reverse();
          slide.addChart(
            ppt.ChartType.bar,
            [{ name: o.series, labels: reversed.map((a) => a[0]), values: reversed.map((a) => a[1]) }],
            {
              ...geom(o),
              barDir: "bar",
              barGrouping: "clustered",
              showLegend: false,
              showTitle: false,
              chartColors: reversed.map((_, i) => (i ? "849BB4" : color(spec.accent))),
              showValue: true,
              dataLabelPosition: "outEnd",
              dataLabelColor: color(spec.fg),
              dataLabelFormatCode: Project.chartFormat(o.pairs),
              dataLabelFontBold: true,
              dataLabelFontSize: 20,
              catAxisLabelFontSize: 20,
              catAxisLabelColor: color(spec.fg),
              catAxisLabelFontFace: "Arial",
              valAxisMinVal: 0,
              valAxisMaxVal: Math.max(...o.pairs.map((a) => a[1])) * 1.3,
              valAxisHidden: true,
              catAxisLineShow: false,
              catAxisMajorTickMark: "none",
              valGridLine: { style: "none" },
              catAxisLabelFontBold: true,
              showCatName: false,
            },
          );
        } else {
          slide.addText(o.copy, {
            ...geom(o),
            objectName: o.role,
            fontFace: "Arial",
            fontSize: o.size * 0.75,
            bold: o.bold,
            color: color(o.color),
            margin: 0,
            align: "left",
            valign: "top",
            paraSpaceAfter: 0,
            paraSpaceBefore: 0,
            wrap: false,
            lineSpacing: o.line * 0.75,
            breakLine: false,
          });
        }
      }
      slide.addNotes([s.say, s.source ? "\n\nSources\n" + s.source : ""].join(""));
    }
    return structure(p, await ppt.write({ outputType: "arraybuffer" }));
  }
  function review(p) {
    const t = Project.timeline(p);
    return [
      "# Review of " + p.title,
      "Audience — " + p.audience,
      p.decision,
      "## Checks",
      ...issueList(p)
        .concat(warnings(p))
        .map((x) => "- " + x),
      "## Read through",
      "Read the script aloud without the slides. Does the ending answer the opening? Which fact or exception could change the decision? Does each chart compare the same measure, direction and basis?",
      "Verify the decision, claims and units against the cited sources. Listen for pronunciation, pace and clipped words. Watch the exported video once at full speed. Record the reviewer and date.",
      ...p.scenes.flatMap((s, i) => [
        "## " + s.id + "  /  " + t.scenes[i].start.toFixed(2) + " s  /  " + s.title,
        "Voice " + Project.voice(s) + (t.scenes[i].estimated ? " (estimated duration)" : ""),
        s.say,
        ["On screen", s.layout === "metric" ? s.value : "", s.body, s.layout === "chart" ? s.data : ""].filter(Boolean).join("\n"),
        s.source,
        ...s.notes.map((n) => "- [" + (n.done ? "x" : " ") + "] +" + n.at.toFixed(1) + "s " + n.text),
      ]),
    ].join("\n\n");
  }
  async function packet(p, render) {
    const zip = new JSZip();
    zip.file("project.brief.json", json(p));
    zip.file("brief.md", brief(p));
    zip.file("brief.html", printable(p));
    zip.file("slides.pptx", await deck(p));
    zip.file("review.md", review(p));
    zip.file("script.json", json(Project.script(p)));
    zip.file("narration.txt", p.scenes.map((s) => s.title + "\n" + s.say).join("\n\n"));
    zip.file("build/timeline.json", json(Project.timeline(p)));
    if (render) {
      zip.file("preview.mp4", render.blob);
      zip.file("build/narration.wav", render.wav);
      zip.file("format.txt", "H.264 / " + render.codec + " / 1080p30");
    }
    return zip.generateAsync({ type: "blob" });
  }
  return { printable, brief, deck, packet, review, issueList, warnings };
})();

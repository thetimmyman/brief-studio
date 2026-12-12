const { chromium } = require("playwright");
const assert = require("node:assert/strict"),
  fs = require("node:fs"),
  path = require("node:path");
const folder = path.resolve("dist/proof");
fs.mkdirSync(folder, { recursive: true });
(async () => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM || undefined,
    args: ["--disable-dev-shm-usage"],
  });
  try {
    const p = await browser.newPage({ viewport: { width: 1440, height: 960 }, acceptDownloads: true });
    p.setDefaultTimeout(6000);
    const errors = [];
    const project = JSON.parse(fs.readFileSync("sample.json"));
    p.on("dialog", (d) => d.accept());
    p.on("pageerror", (e) => {
      errors.push(e.message);
      console.log("Page error", e.message);
    });
    p.on("request", (r) => {
      if (/^https?:/.test(r.url())) errors.push("network " + r.url());
    });
    p.on("console", (m) => {
      if (m.type() === "error") console.log(m.text().slice(0, 200));
    });
    await p.goto(require("node:url").pathToFileURL(path.resolve(process.env.APP || "dist/Brief Studio.html")).href);
    const click = (s) => p.locator("#" + s).click();
    const save = async (id, file) => {
      const [d] = await Promise.all([p.waitForEvent("download", { timeout: 90000 }), click(id)]);
      await d.saveAs(path.join(folder, file));
    };
    await p.waitForSelector("#outline button");
    await p.screenshot({ path: folder + "/editor.png", fullPage: true });
    assert.equal(await p.locator("#outline button").count(), 5);
    await click("review");
    await p.fill("#feedback", "Keep this draft note.");
    await p.focus("#readThrough");
    await p.keyboard.press("Enter");
    assert.equal(await p.locator(".readScene").count(), 5);
    await p.locator(".readScene summary").nth(1).click();
    assert.match(await p.locator(".readScene").nth(1).innerText(), /Example gate log/);
    await click("readBack");
    assert.equal(await p.inputValue("#feedback"), "Keep this draft note.");
    await p.fill("#feedback", "");
    await click("readThrough");
    await click("readEdit1");
    assert.equal(await p.inputValue("#say"), project.scenes[1].say);
    assert.equal(await p.evaluate(() => document.activeElement.id), "say");
    await p.fill("#source", "Station log. About 38 minutes. Stop below 97%.");
    await p.fill("#say", "It took 38 minutes. Stop at 97%.");
    await click("review");
    await save("notesFile", "reading.md");
    assert.match(fs.readFileSync(path.join(folder, "reading.md"), "utf8"), /about 38/i);
    await click("readThrough");
    await click("readFilter");
    assert.equal(await p.locator(".readScene:visible").count(), 1);
    assert.match(await p.innerText("#reading"), /threshold/i);
    assert.match(await p.innerText("#reading"), /about 38/i);
    for (const width of [1300, 390]) {
      await p.setViewportSize({ width, height: 840 });
      assert(await p.locator("#modal").evaluate((d) => d.scrollWidth <= d.clientWidth + 1));
      await p.screenshot({ path: folder + "/reading" + width + ".png" });
    }
    await p.setViewportSize({ width: 1440, height: 960 });
    await click("readFilter");
    await click("readEdit1");
    await p.fill("#source", project.scenes[1].source);
    await p.fill("#say", project.scenes[1].say);
    await click("review");
    await click("readThrough");
    assert.equal(await p.locator(".readScene .warning").count(), 0);
    await click("readEdit0");
    // Keep the complete qualifier and the decision conditions on the slide.
    await click("review");
    await click("readThrough");
    await click("readEdit1");
    await p.fill("#value", "about 125,000");
    await click("review");
    assert.doesNotMatch(await p.innerText("#panel"), /shorten key figure/i);
    await p.keyboard.press("Escape");
    await p.screenshot({ path: folder + "/estimate.png" });
    await p.fill("#value", "an impossibly long and unsupported key figure");
    await click("review");
    assert.match(await p.innerText("#panel"), /shorten key figure/i);
    await p.keyboard.press("Escape");
    await p.fill("#value", project.scenes[1].value);
    await click("review");
    await click("readThrough");
    await click("readEdit4");
    await p.fill("#body", "Test at the east dock\nKeep the current staffing level\nReport after the trial");
    await click("review");
    assert.doesNotMatch(await p.innerText("#panel"), /at most two decision lines|shorten decision/i);
    await p.keyboard.press("Escape");
    await p.screenshot({ path: folder + "/conditions.png" });
    await p.fill("#body", project.scenes[4].body);
    await click("review");
    await click("readThrough");
    await click("readEdit0");
    await click("review");
    await click("compare");
    const inputs = ["Leader", "Partner"].map((id, i) => ({
      name: id + ".brief.json",
      mimeType: "application/json",
      buffer: Buffer.from(
        JSON.stringify({ ...project, brand: "HIDDEN_BRAND", title: "PRIVATE_TITLE", scenes: project.scenes.slice(i) }),
      ),
    }));
    await p.locator("#pairFiles").setInputFiles(inputs);
    await p.waitForSelector("#laneA");
    assert.doesNotMatch(await p.innerText("#panel"), /HIDDEN_BRAND|PRIVATE_TITLE|Leader\.brief\.json|Partner\.brief\.json/);
    await p.screenshot({ path: folder + "/blind.png" });
    await click("forwardA");
    assert.match(await p.innerText("#posA"), /^2/);
    await p.setViewportSize({ width: 390, height: 844 });
    await p.screenshot({ path: folder + "/blind-narrow.png" });
    assert(await p.locator("#modal").evaluate((d) => d.scrollWidth <= d.clientWidth));
    await p.setViewportSize({ width: 1440, height: 960 });
    await click("revealPair");
    assert.equal(await p.locator("#resultPair").textContent(), "");
    for (const choice of await p.locator("#ballot select").all()) await choice.selectOption({ index: 1 });
    await click("revealPair");
    assert.match(await p.innerText("#resultPair"), /Leader\.brief\.json/);
    await save("scorecard", "ballot.json");
    const ballot = JSON.parse(fs.readFileSync(folder + "/ballot.json"));
    assert.doesNotMatch(JSON.stringify(ballot), /Leader|Partner|PRIVATE_TITLE|HIDDEN_BRAND|Dock|\.json/);
    assert.equal(ballot.votes.decision, "A");
    await click("close");
    assert.equal(await p.locator("#outline button").count(), 5);
    if (process.env.PREVIOUS) {
      await p.locator("#file").setInputFiles(process.env.PREVIOUS);
      await p.waitForFunction(() => document.querySelector("#state").textContent === "Opened locally");
      await click("export");
      await save("cut", "first.zip");
      await p.keyboard.press("Escape");
      for (const i of [0, 4]) {
        await p.locator("#outline button").nth(i).click();
        for (const key of ["title", "body"]) await p.locator("#" + key).fill(project.scenes[i][key]);
      }
    }
    await click("export");
    await save("slides", "sample.pptx");
    await save("printBrief", "brief.html");
    const reader = await browser.newPage();
    await reader.goto(require("node:url").pathToFileURL(folder + "/brief.html").href);
    assert.ok((await reader.locator("body").innerText()).includes("25"));
    await reader.pdf({ path: folder + "/brief.pdf", format: "Letter", printBackground: true });
    await reader.close();
    await save("packet", "sample.zip");
    if (process.env.CUT) {
      await save("cut", "production.zip");
      const message = await p.locator("#message").textContent();
      console.log(message);
      if (process.env.PREVIOUS) assert.match(message, /Reused 3 scenes/);
      await save("viewer", "viewer.html");
      const review = await browser.newPage({ acceptDownloads: true });
      await review.goto(require("node:url").pathToFileURL(folder + "/viewer.html").href);
      assert.equal((await review.content()).includes("Example gate log"), false);
      await review.locator("video").evaluate((v) => (v.currentTime = 10));
      await review.fill("#comment", "Explain the median.");
      await review.click("#add");
      const [reply] = await Promise.all([review.waitForEvent("download"), review.click("#send")]);
      await reply.saveAs(folder + "/reply.json");
      await review.close();
      await p.keyboard.press("Escape");
      await click("review");
      await p.locator("#replyFile").setInputFiles(folder + "/reply.json");
      await p.waitForFunction(() => document.querySelector("#panel").textContent.includes("Explain the median."));
      await p.locator("#replyFile").setInputFiles(folder + "/reply.json");
      await p.waitForFunction(() => document.querySelector("#message").textContent.includes("already"));
      await p.keyboard.press("Escape");
      await p.locator("#outline button").first().click();
      await p.fill("#title", "Different cut");
      await click("review");
      await p.locator("#replyFile").setInputFiles(folder + "/reply.json");
      await p.waitForFunction(() => document.querySelector("#message").textContent.includes("different cut"));
    }
    await p.keyboard.press("Escape");
    await save("save", "sample.json");
    assert.ok(JSON.parse(fs.readFileSync(folder + "/sample.json")).scenes[0].image);
    await p.locator("#outline button").first().click();
    await p.locator("#title").fill("Changed title");
    assert.match(await p.locator("#voiceState").innerText(), /Ready/);
    await p.locator("#say").fill("Changed speech.");
    await click("export");
    assert.ok(await p.locator("#cut").isDisabled());
    await p.keyboard.press("Escape");
    await click("pin");
    await p.locator("#feedback").fill("Shorten this line");
    await click("addNote");
    await p.locator("#n0").check();
    await p.keyboard.press("Escape");
    await click("down");
    await save("save", "revision.json");
    const revised = JSON.parse(fs.readFileSync(folder + "/revision.json"));
    assert.equal(revised.scenes[1].notes[0].done, true);
    assert.equal(revised.scenes[1].id, "opening");
    await click("copy");
    await click("remove");
    await click("new");
    await p.locator("#projectName").fill("Team check");
    await p.selectOption("#template", "cover,image,steps,decision");
    await click("apply");
    assert.equal(await p.locator("#outline button").count(), 4);
    assert.equal(await p.locator("#title").inputValue(), "Team check");
    await click("assist");
    await p.locator("#response").fill(JSON.stringify(project));
    await click("applyDraft");
    assert.equal(await p.locator("#outline button").count(), 5);
    await p.locator("#file").setInputFiles(folder + "/sample.json");
    await p.waitForFunction(() => document.querySelector("#state").textContent === "Opened locally");
    await click("all");
    await p.waitForFunction(() => document.querySelector("#seek").value > 0.1);
    await click("all");
    await click("play");
    await p.waitForFunction(() => document.querySelector("#seek").value > 0.3);
    await click("play");
    await p.locator("#seek").press("ArrowRight");
    await click("timing");
    await p.fill("#cue1", "0");
    await click("acceptTiming");
    assert.match(await p.locator("#message").innerText(), /one cue/);
    await p.fill("#cue1", "3.12");
    await click("acceptTiming");
    await save("save", "cues.json");
    assert.equal(JSON.parse(fs.readFileSync(folder + "/cues.json")).scenes[0].audio.cues[1], 3.12);
    await p.locator("#audioFile").setInputFiles("example/opening.mp3");
    await p.waitForFunction(() => document.querySelector("#voiceHint").textContent.includes("estimated"));
    await save("save", "import.json");
    assert.ok(
      JSON.parse(fs.readFileSync(folder + "/import.json")).scenes[0].audio.data.startsWith("data:audio/wav;base64,"),
    );
    await p.locator("#outline button").nth(3).click();
    for (const width of [390, 960, 1440]) {
      await p.setViewportSize({ width, height: 840 });
      assert.equal(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
      await p.screenshot({ path: folder + "/screen" + width + ".png", fullPage: true });
    }
    if (process.env.STYLE) {
      await click("brandKit");
      await p.locator("#styleFile").setInputFiles(process.env.STYLE);
      await p.waitForFunction(() => document.querySelector("#theme").hidden);
      await p.locator("#setup").click();
      await p.locator("#brand").fill("Training");
      await click("apply");
      await p.screenshot({ path: folder + "/style.png" });
      await click("export");
      await save("slides", "brand.pptx");
    }
    assert.deepEqual(errors, []);
    console.log("Editable sample and export packet saved");
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});

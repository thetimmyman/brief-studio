/* Run against a newly created disposable instance with no personal library data. */
const { chromium } = require("playwright");
const { randomBytes } = require("node:crypto");
const { pathToFileURL } = require("node:url");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const folder = path.resolve("dist/proof");
const setup = path.resolve(process.argv[2], "Set up Brief Studio.html");
const movie = path.resolve(process.argv[3]);
const pass = randomBytes(24).toString("hex");
const fakeMember = randomBytes(22).toString("hex");
const errors = [];
async function password(page, value) {
  await page.fill("#id_new_password1", value);
  await page.fill("#id_new_password2", value);
  await page.locator('button[type="submit"]').click();
  await page.waitForSelector(".heading");
}
async function desktop(page, name, width = 1440, height = 960) {
  await page.setViewportSize({ width, height });
  await page.evaluate(async () => document.fonts.ready);
  await page.screenshot({ path: path.join(folder, name + ".png") });
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), name + " has horizontal overflow");
}
(async () => {
  fs.mkdirSync(folder, { recursive: true });
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined });
  try {
    const p = await browser.newPage({ acceptDownloads: true });
    p.setDefaultTimeout(6000);
    p.on("pageerror", (e) => errors.push(e.message));
    p.on("console", (e) => {
      if (e.type() === "error") errors.push(e.text().split("http")[0].slice(0, 160));
    });
    p.on("request", (r) => {
      if (/^https?:/.test(r.url()) && new URL(r.url()).hostname !== "127.0.0.1") errors.push("Unexpected network request");
    });
    await p.goto(pathToFileURL(setup).href);
    await p.waitForFunction(() => document.getElementById("activationCode")?.value.length > 12);
    assert.equal(new URL(p.url()).hash, "");
    await desktop(p, "first-login");
    await desktop(p, "first-login-mobile", 390, 844);
    await password(p, pass);
    assert(!fs.existsSync(setup));
    await desktop(p, "empty-library");
    const style = { version: 1, name: "Example team", accent: "#057763", logo: "", background: "" };
    await p.click("summary");
    await p.click('a[href="/brand/"]');
    await p
      .locator("#style")
      .setInputFiles({ name: "demo.brief-style.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(style)) });
    await p.getByText("Save as default").click();
    await p.getByText("New branded brief").click();
    assert(await p.isChecked("#useProfile"));
    await p.fill("#projectName", "New branded brief");
    await p.click("#apply");
    assert.equal(await p.locator("#brandKit").getAttribute("title"), style.name);
    await p.click("#keep");
    await p.waitForFunction(() => document.querySelector("#state").textContent === "Saved to library");
    await p.click("#new");
    await p.uncheck("#useProfile");
    await p.fill("#projectName", "New neutral brief");
    await p.click("#apply");
    assert.equal(await p.locator("#brandKit").textContent(), "Brand");
    await p.click("#brandKit");
    await p.click("#applyProfile");
    await p.waitForFunction(() => document.getElementById("brandKit").textContent.includes("✓"));
    await p.click("#keep");
    await p.waitForFunction(() => document.querySelector("#state").textContent === "Saved to library");
    await p.click("#libraryHome");
    await require("./writer.cjs")(p, desktop);
    await p.locator('.heading a[href="/add/"]').click();
    await p.locator("#id_video").setInputFiles(movie);
    await p.fill("#id_title", "Weekly operations update");
    await p.fill("#id_collection", "Operations");
    await p.locator("#upload").click();
    await p.waitForSelector("video");
    const watch = p.url();
    const direct = await p.locator("video").evaluate((v) => v.src);
    await p.waitForFunction(() => document.querySelector("video").readyState >= 1);
    await p.locator("video").evaluate(async (v) => {
      v.muted = true;
      await v.play();
    });
    await p.waitForFunction(() => document.querySelector("video").currentTime > 0.15);
    await p.fill("#note", "Check the timing");
    await p.click(".noteform button");
    await p.waitForSelector(".note");
    await p.click(".note .bare");
    await p.waitForSelector(".note.resolved");
    await desktop(p, "sample-watch", 960, 620);
    await desktop(p, "sample-watch-mobile", 390, 844);
    const home = path.resolve(process.argv[2]);
    const stored = fs.readdirSync(home, { recursive: true }).filter((name) => name.endsWith(".mp4") && path.join(home, name) !== movie);
    assert.equal(stored.length, 1);
    const place = path.join(home, stored[0]);
    fs.renameSync(place, place + ".away");
    await p.reload();
    await p.waitForSelector(".lost");
    assert.equal(await p.locator("video, .noteform, [data-seek]").count(), 0);
    assert.equal(await p.locator(".note.resolved").count(), 1);
    await desktop(p, "missing-watch", 960, 620);
    await desktop(p, "missing-watch-mobile", 390, 844);
    fs.renameSync(place + ".away", place);
    await p.getByText("Check again").click();
    await p.waitForFunction(() => document.querySelector("video")?.readyState >= 1);
    await p.click(".back");
    await p.fill("#search", "No matches here");
    await p.waitForSelector("#empty");
    await p.click("#clear");
    assert.equal(await p.locator(".card:visible").count(), 1);
    await p.goto(new URL("/studio/", watch).href);
    await p.waitForSelector("#outline button");
    await p.fill("#title", "Different for the new revision");
    await p.click("#keep");
    await p.waitForFunction(() => document.getElementById("state").textContent === "Saved to library");
    await p.click("#libraryHome");
    await p.click('a[href="/revisions/"]');
    await p.locator(".version").first().click();
    await p.waitForFunction(() => document.getElementById("title").value === "Different for the new revision");
    await desktop(p, "connected-editor", 1500, 930);
    await p.click("#libraryHome");
    // A single spoken scene exercises actual browser encoding without a long render.
    await p.goto(new URL("/studio/", watch).href);
    await p.waitForSelector("#outline button");
    const original = await p.evaluate(() => {
      const brief = JSON.parse(document.getElementById("example").textContent);
      brief.scenes = brief.scenes.slice(0, 1);
      brief.title = "Single scene pilot";
      return brief;
    });
    await p
      .locator("#file")
      .setInputFiles({ name: "demo.brief.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(original)) });
    await p.waitForFunction(() => document.querySelectorAll("#outline button").length === 1);
    await p.click("#export");
    assert.equal(await p.locator("#libraryCut").count(), 1);
    await p.click("#libraryCut");
    await p.waitForSelector("#openCut", { timeout: 60000 });
    await p.click("#openCut");
    await p.waitForSelector("video");
    assert.equal(await p.locator("h1").textContent(), original.title);
    const output = p.url();
    const companion = await p.locator(".deliveries a").evaluateAll((links) => links.map((a) => a.href));
    assert(companion.length >= 6);
    const kit = path.join(process.argv[2], "sample-production.zip");
    for (const url of companion) {
      const download = await p.request.get(url);
      assert.equal(download.status(), 200);
      assert.match(download.headers()["content-disposition"], /attachment/);
      assert((await download.body()).length > 10);
      if (url.endsWith("/packet/")) fs.writeFileSync(kit, await download.body());
      await download.dispose();
    }
    await p.goto(new URL("/add/", output).href);
    assert.equal(await p.locator("#packet").count(), 1);
    await p.locator("#packet").setInputFiles(kit);
    await p.click("#bring");
    await p.waitForSelector("video");
    assert.equal(p.url(), output);
    await p.fill("#note", "Move the deadline");
    await p.click(".noteform button");
    await p.waitForSelector(".note");
    await desktop(p, "delivered", 1320, 900);
    await p.click("#editCut");
    await p.waitForFunction(() => document.querySelectorAll("#outline button").length === 1);
    assert.equal(await p.locator("#say").inputValue(), original.scenes[0].say);
    assert.match(await p.locator("#voiceState").innerText(), /Ready/);
    await p.click("#review");
    assert.match(await p.locator("#panel").innerText(), /Move the deadline/);
    await p.keyboard.press("Escape");
    await p.fill("#title", "A revised decision");
    await p.click("#keep");
    await p.waitForFunction(() => document.getElementById("state").textContent === "Saved to library");
    await p.click("#libraryHome");
    await p.click('a[href="/revisions/"]');
    await p.locator(".version").first().click();
    await p.waitForFunction(() => document.getElementById("title").value === "A revised decision");
    await p.click("#export");
    assert.match(await p.locator("#libraryCut").innerText(), /Save next cut/);
    await p.click("#libraryCut");
    await p.waitForSelector("#openCut", { timeout: 60000 });
    await p.click("#openCut");
    await p.waitForSelector("video");
    assert.notEqual(output, p.url());
    const second = p.url();
    assert.equal(await p.locator(".switch a").count(), 3);
    await p.locator(".switch a").first().click();
    assert.equal(p.url(), output);
    await p.click(".back");
    await p.getByText(original.title, { exact: true }).click();
    assert.equal(p.url(), second);
    await p.click("summary");
    await p.click('a[href="/accounts/"]');
    await p.fill("#id_username", "colleague");
    await p.getByRole("button", { name: "Add account" }).click();
    const [entry] = await Promise.all([p.waitForEvent("download"), p.getByText("Download setup file").click()]);
    const memberSetup = path.join(process.argv[2], "test-member.html");
    await entry.saveAs(memberSetup);
    const member = await browser.newPage();
    member.setDefaultTimeout(6000);
    await member.goto(pathToFileURL(memberSetup).href);
    await member.waitForSelector("#activationCode", { state: "attached" });
    await password(member, fakeMember);
    assert.equal(await member.locator('a[href="/studio/?write=1"]').count(), 0);
    assert.equal(await member.locator(".card").count(), 0);
    assert.equal((await member.request.get(watch)).status(), 404);
    assert.equal((await member.request.get(direct)).status(), 404);
    for (const url of [output, ...companion]) assert.equal((await member.request.get(url)).status(), 404);
    await desktop(p, "sample-accounts", 1200, 860);
    p.once("dialog", (d) => d.accept());
    await p.getByRole("button", { name: "Disable" }).click();
    await p.waitForSelector("text=Disabled");
    await member.reload();
    assert.equal(new URL(member.url()).pathname, "/login/");
    await p.click("summary");
    await p.getByText("Sign out").click();
    await p.waitForSelector("#id_password");
    assert.equal((await p.request.get(direct, { maxRedirects: 0 })).status(), 302);
    await p.fill("#id_username", "owner");
    await p.fill("#id_password", pass);
    await p.click('button[type="submit"]');
    await p.waitForSelector(".card");
    assert.deepEqual(errors, []);
    console.log("Login, upload, playback, notes, revisions, ZIP import, two linked cuts and separate accounts passed.");
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(
    e.name,
    e.message.split("Call log:")[0].slice(0, 350),
    e.stack
      .split("\n")
      .filter((x) => x.includes("library.cjs"))
      .slice(-2),
  );
  process.exitCode = 1;
});

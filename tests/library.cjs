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
    await p.waitForSelector("#activationCode", { state: "attached" });
    assert.equal(new URL(p.url()).hash, "");
    assert(await p.locator("#activationCode").evaluate((e) => e.value.length > 12));
    await desktop(p, "first-login");
    await desktop(p, "first-login-mobile", 390, 844);
    await password(p, pass);
    assert(!fs.existsSync(setup));
    await desktop(p, "empty-library");
    await p.locator(".heading a").click();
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
    await p.click(".back");
    await p.fill("#search", "No matches here");
    assert(await p.isVisible("#empty"));
    await p.click("#clear");
    assert.equal(await p.locator(".card:visible").count(), 1);
    await p.goto(new URL("/studio/", watch).href);
    await p.waitForSelector("#outline button");
    await p.fill("#title", "Different for the new revision");
    await p.click("#keep");
    await p.waitForFunction(() => document.getElementById("state").textContent === "Saved to library");
    await p.click("#libraryHome");
    await p.click('a[href="/revisions/"]');
    await p.click(".version");
    await p.waitForFunction(() => document.getElementById("title").value === "Different for the new revision");
    await desktop(p, "connected-editor", 1500, 930);
    await p.click("#libraryHome");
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
    assert.equal(await member.locator(".card").count(), 0);
    assert.equal((await member.request.get(watch)).status(), 404);
    assert.equal((await member.request.get(direct)).status(), 404);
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
    console.log("First login, upload, playback, notes, revisions, member isolation, disable and login passed.");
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

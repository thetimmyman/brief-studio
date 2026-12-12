const assert = require("node:assert/strict");
module.exports = async (p, desktop) => {
  const stages = [];
  const trace = (r) => {
    if (r.url().includes("/writer/")) {
      stages.push(r.url().split("/").at(-2));
      assert.doesNotMatch(r.postData(), /data:image|Example team|data:audio|PRIVATE_MARKER/);
    }
    if (r.url().includes("/narrate/")) assert.deepEqual(Object.keys(r.postDataJSON()).sort(), ["lines", "speaker"]);
  };
  p.on("request", trace);
  await p.locator('a[href="/studio/?write=1"]').click();
  await p.waitForSelector("#makeDraft");
  await desktop(p, "writing", 1366, 900);
  await desktop(p, "writing-mobile", 390, 844);
  await p.setViewportSize({ width: 1440, height: 960 });
  await p.click("#makeDraft");
  assert.equal(await p.locator("#wa").evaluate((el) => el === document.activeElement), true);
  await p.click("#exampleWriter");
  await p.click("#planOnly");
  await p.waitForSelector("#angle1");
  assert.doesNotMatch(await p.locator("#angle0").textContent(), /999/);
  await p.click("#angle1");
  await p.waitForSelector("#openWritten");
  assert.deepEqual(stages, ["plan", "draft", "review", "revise", "proof"]);
  assert.match(await p.innerText("#draftStatus"), /Revised/);
  await desktop(p, "writing-review");
  await p.click("#compareWritten");
  await p.waitForFunction(() => document.getElementById("draftStatus").textContent.includes("First draft"));
  assert.match(await p.locator("#panel").textContent(), /95/);
  await p.click("#compareWritten");
  await p.waitForFunction(() => document.getElementById("draftStatus").textContent.includes("Revised"));
  await p.click("#storyNext");
  await p.getByText("Evidence for this slide").click();
  assert.match(await p.innerText("#citation"), /May gate log/);
  await p.click("#openWritten");
  assert.equal(await p.locator("#brandKit").getAttribute("title"), "Example team");
  assert.equal(await p.locator("#review").textContent(), "Review (1)");
  assert.equal(await p.inputValue("#title"), "Rethink morning arrivals");
  assert.doesNotMatch(await p.innerText("#outline"), /707/);
  await p.click("#tts");
  await p.click("#speakMissing");
  await p.waitForFunction(() => document.getElementById("voiceState").textContent.startsWith("Ready"));
  const oldSource = await p.inputValue("#source");
  for (const apply of [false, true]) {
    await p.click("#assist");
    await p.click("#rewriteScene");
    await p.fill("#rewriteRequest", "Make the ask explicit");
    await p.click("#rewriteGo");
    await p.click(apply ? "#acceptRewrite" : "#discardRewrite");
    assert.equal(await p.inputValue("#title"), apply ? "Test staggered mornings" : "Rethink morning arrivals");
  }
  assert.equal(await p.inputValue("#source"), oldSource);
  assert.match(await p.innerText("#voiceState"), /Script changed/);
  await p.click("#tts");
  assert.match(await p.locator("#speakMissing").innerText(), /1 of 5/);
  await p.click("#speakMissing");
  await p.waitForFunction(() => document.getElementById("voiceState").textContent.startsWith("Ready"));
  await p.click("#keep");
  await p.waitForFunction(() => document.getElementById("state").textContent === "Saved to library");
  await p.click("#libraryHome");
  await p.waitForSelector(".heading");
  p.off("request", trace);
};

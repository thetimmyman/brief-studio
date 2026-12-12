/** Optional headless interface. Use the exact editor that will open this project. */
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");
const { chromium } = require("playwright");

async function render(app, source, output, mode) {
  if (!output || !app || !source || (mode && mode !== "--review"))
    throw Error('node render.cjs "Brief Studio.html" input.brief.json new.zip [--review]');
  if (fs.existsSync(output)) throw Error("Output already exists. Choose a new cut.");
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined, args: ["--disable-dev-shm-usage"] });
  try {
    const page = await browser.newPage({ acceptDownloads: true });
    await page.route(/^https?:/, (route) => route.abort());
    page.on("pageerror", (e) => console.error(e.message));
    await page.goto(pathToFileURL(path.resolve(app)).href);
    await page.locator("#file").setInputFiles(path.resolve(source));
    await page.waitForFunction(
      () => document.querySelector("#state").textContent === "Opened locally" || !document.querySelector("#toast").hidden,
    );
    if (await page.isVisible("#toast")) throw Error(await page.innerText("#toast"));
    await page.click("#export");
    const action = mode ? "#packet" : "#cut";
    if (await page.isDisabled(action)) throw Error(await page.innerText("#panel"));
    const saved = page.waitForEvent("download", { timeout: 1800000 });
    const error = page
      .waitForFunction(
        () =>
          !document.querySelector("#panel").inert &&
          !!document.querySelector("#message").textContent &&
          !/Download requested|^H.264/.test(document.querySelector("#message").textContent),
        null,
        { timeout: 1800000 },
      )
      .then(() => {
        throw Error("Export failed. Check the project in Brief Studio.");
      });
    await page.click(action);
    const download = await Promise.race([saved, error]);
    fs.copyFileSync(await download.path(), output, fs.constants.COPYFILE_EXCL);
    console.log("Saved " + output);
  } finally {
    await browser.close();
  }
}
render(...process.argv.slice(2)).catch((e) => {
  console.error(e.message);
  process.exitCode = 1;
});

# Maintaining the portable editor

The source of truth is this repository. The portable editor works offline. The private library can use owner-configured writing and voice adapters. Do not add company assets to this directory. Keep private style files and generated cuts outside the checkout.

## Build a release

Run from this directory with Node.js, npm and Python 3.11 or newer.

    npm ci --ignore-scripts --no-audit --no-fund
    python3 build.py --release

The application in dist/Brief Studio.html is standalone. The allowlist in build.py creates dist/Brief Studio.zip with that file, licenses, instructions and optional local tools. The five MP3s are synthetic Kokoro am_michael narration at normal speed, using the exact lines in sample.json. The cover is an AI-generated fictional illustration. Update example/timing.json and all affected audio with any sample script change. Build refuses mismatched example text. Do not package a working folder, a local model, or a project from a real engagement.

## What to change

| File | Responsibility |
|---|---|
| project.js | Reader for format v1, audio validity, chart inputs, stable scene IDs, frame timeline and motion script |
| evidence.js | Shared, advisory source checks for imported, manually edited and generated scenes |
| layout.js | Shared scene layout, text fit, image placement and animation with shared easing curves |
| editor.js, index.html, style.css | Local editing, brand files, cue correction, model prompts and review state |
| outputs.js | Reader brief, speaker notes, native PowerPoint objects and private ZIPs |
| compare.js | Local blind draft review and content-free scorecards |
| feedback.js | Offline movie review and cut-specific feedback import |
| video.js | Audio decoding, frame cache, WebCodecs and MP4 muxing |
| voice.py | Beat cache, local Kokoro and external adapter protocol |
| finish.py | Deck readback, audio mastering, final checks, stills and local v2 save |
| render.cjs, produce.py | Headless export using the same editor as coworkers |

The external dependencies are pinned in package-lock.json. Keep browser dependencies bundled and notices current. The current MP4 muxer is a pinned legacy library. Substitute a new muxer in video.js and recheck frame timestamps, AAC and Opus before updating the lock. Do not change project schema just to replace an encoder. Preserve the former reader and introduce a migration if the project format changes. Reject files from an unsupported future format. Avoid silently regenerating manual recordings.

## Verification

Use approved isolated workspaces. Install Playwright in a separate test environment or set NODE_PATH to its module directory. Set CHROMIUM if the bundled browser lacks H.264. The tested combination is Playwright 1.66.0 with desktop Chromium. Tests use synthetic fixtures. Set CUT=1 for the media round trip. Use PREVIOUS only with an older synthetic example having the same IDs and different first and last headlines.

    node --test tests/project.cjs tests/drafts.cjs tests/evidence.cjs tests/video.cjs
    python3 -m unittest discover -s tests
    node tests/automation.cjs
    CUT=1 node tests/browser.cjs
    python3 finish.py dist/proof/production.zip dist/proof/finished
    python3 tests/deck.py dist/proof/finished

The tests use a fresh destination for each finished folder. Inspect the browser captures and exported deck at full size. Compare against the final movie frames. Confirm the review copy opens offline and timestamped responses cannot be applied to a different cut. Test a new model with a representative sample before changing any defaults. Inspect the ZIP entries and extract a clean copy outside the source tree. Run the app from the extracted HTML, with network disabled. The private style test accepts STYLE pointing at a local style. Its screenshot and deck must remain outside source control.

Export the full narrated example in an interactive desktop browser as well. A headless browser can select a different encoder. The renderer requests software H.264 where supported, falls back to the default encoder when unavailable and stops if a queue or flush stalls. Check the saved movie's frame count and narration against the timeline.

## Private library

Django supplies authentication, sessions, form validation, CSRF checks, templates and migrations. Waitress serves the app on IPv4 loopback. The data directory lives outside the source tree. Use a disposable directory for development. The local catalog command accepts filesystem paths from the operator. The browser can only upload content or request an account-owned object by its ID.

* library/importing.py indexes movie files, validates timing and builds cover frames. library/uploads.py stores browser uploads under random names.
* library/views.py serves authenticated playback, including byte ranges, thumbnails, companion files and per-cut notes.
* library/productions.py validates Studio packets with the same timeline and PowerPoint checks as the finishing tool. library/scenes.py samples source clips on request. Keep these files outside the portable ZIP.
* library/branding.py handles account styles. Use python studio.py set_brand /path/to/team.brief-style.json --user owner to seed an empty profile. The command refuses to overwrite a different default.
* library/writing.py defines the stage prompts and schemas. library/writer.py and library/narration.py call only operator-configured tools. The editor text and voice adapters live under library/assets. Keep all operator settings and voice caches out of version control. See [the operator guide](WRITING.md).
* library/accounts.py owns setup, enrollment and access changes. No account is created from an anonymous web request.
* library/editor.py and library/assets/bridge.js connect the bundled editor to immutable saved revisions. The portable build omits the bridge and blocks connections.

Run these checks in the virtual environment after building. The preview test starts its own short-lived server, creates two fictional accounts and a disposable video, and opens real browser controls. A deterministic adapter exercises writing, revision, one-slide edits and narration with no external inference. It needs Playwright for Node and FFmpeg.

    python studio.py check
    python studio.py makemigrations --check --dry-run
    python studio.py test library
    python tests/preview.py
    python tests/release.py "dist/Brief Studio.zip"

## Improvement cycle

1. Choose one concrete bottleneck such as time to first preview, unclear slide hierarchy, voice pacing or the number of steps to revise a cut. Record the baseline with the fictional example.
2. Add a failing check at the affected interface. Keep a compatible reader for existing projects. Try new tools against the same input.
3. Rerun the affected checks above. Include a reversal in which different choices lead under different assumptions. Listen to the rendered figures independently of the script. Record a reproducible error as a small fictional test, keeping original evidence and recordings private. Review a finished deck, narration and video at normal playback speed. Check the experience on both desktop and narrow screens.
4. Review every file in the exact release tree. Distribute only the explicitly built portable kit. Keep private inputs, test captures and service data outside version control.
5. Record the outcome, remaining limits and a rollback path. Only adopt a change that improves the selected measure and preserves the other checks. Repeat for the next bottleneck.

To refresh the library environment, adjust requirements.in, compile the cross-platform lock with uv pip compile --universal --no-header --generate-hashes requirements.in -o requirements.txt and install into a fresh virtual environment. Preserve a stopped copy of the previous data directory before applying migrations. To roll back, use the previous software and its matching data copy.

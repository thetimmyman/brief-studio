# Maintaining the portable editor

The source of truth is this repository. The portable editor works offline. The private library can use owner-configured writing and voice adapters. Do not add company assets to this directory. Keep private style files and generated cuts outside the checkout.

## Build a release

Run from this directory with Rust 1.92 or later (with Cargo), Node.js and npm.

    cargo install --path rust/crates/library --locked
    npm ci --ignore-scripts --no-audit --no-fund
    brief-studio kit release

The application in `dist/Brief Studio.html` is standalone. `brief-studio kit release` creates a reproducible `dist/Brief Studio.zip` with that file, `Notices.txt`, `Start here.txt` and `Guide.md`, then checks the archive before printing its SHA-256. Pass `--tools FOLDER` to bundle optional local programs under `Tools/`. Then also change the sentence in `GUIDE.md` that says the program is not in the ZIP. The release check refuses a program that contains the path of your home folder. Rust writes that path into every build unless you replace it:

    RUSTFLAGS="--remap-path-prefix=$HOME=~" cargo build --manifest-path rust/Cargo.toml --release --locked

The five MP3s are synthetic Kokoro `am_michael` narration at normal speed, using the exact lines in `sample.json`. The cover is an AI-generated fictional illustration. Update `example/timing.json` and all affected audio with any sample script change. Build refuses mismatched example text. Do not package a working folder, a local model, or a project from a real engagement.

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
| render.cjs | Headless browser export using the same editor as coworkers |
| rust/crates/packet | Production ZIP validation, timeline checks and PowerPoint XML readback |
| rust/crates/kokoro | Local Kokoro ONNX speech synthesis, `espeak-ng` discovery and phonemization |
| rust/crates/studio | `voice`, `finish`, `rebuild` and `produce` (narration cache, mastering, stills, local v2 save) |
| rust/crates/kit | `kit build` and `kit release` (offline editor bundle, reproducible ZIP and release checks) |
| rust/crates/library | `brief-studio` CLI, single-file shortcut, private library website, accounts, branding and tool bridges |

The external dependencies are pinned in package-lock.json. Keep browser dependencies bundled and notices current. The current MP4 muxer is a pinned legacy library. Substitute a new muxer in video.js and recheck frame timestamps, AAC and Opus before updating the lock. Do not change project schema just to replace an encoder. Preserve the former reader and introduce a migration if the project format changes. Reject files from an unsupported future format. Avoid silently regenerating manual recordings.

## Verification

Install Rust 1.92 or later, Node.js, FFmpeg and Python 3. Python only runs the example writer. Run these checks from this directory. The packages come first, because the tests build the real editor:

    npm ci --ignore-scripts --no-audit --no-fund
    cargo fmt --manifest-path rust/Cargo.toml --all --check
    cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
    cargo test --manifest-path rust/Cargo.toml --workspace --locked
    brief-studio kit release
    git ls-files -z '*.js' '*.cjs' '*.mjs' | xargs -0 -n1 node --check
    node --test tests/project.cjs tests/drafts.cjs tests/evidence.cjs tests/video.cjs

`rust/crates/kit/tests/editor.sha256` records the checksums of the built editor and its notices. Any change to the editor, the example or a bundled package makes that test fail and print the new lines. Look at the change, then replace the file with them.

The browser tests need Playwright, in a separate test environment or found through `NODE_PATH`, and the editor built by the release command above. Set `CHROMIUM` if the bundled browser lacks H.264. They use synthetic fixtures. Set `CUT=1` for the media round trip. It leaves the Production ZIP that the third command finishes. The last command starts a new library with a made-up writer and voice, and drives it through sign-in, writing, playback, notes and exports. Use a fresh destination each time. Use `PREVIOUS` only with an older synthetic example having the same IDs and different first and last headlines.

    node tests/automation.cjs
    CUT=1 node tests/browser.cjs
    brief-studio finish dist/proof/production.zip dist/proof/finished
    cargo test --release --locked --manifest-path rust/Cargo.toml -p library --test browser -- --ignored

Inspect the browser captures and exported deck at full size. Compare against the final movie frames. Confirm the review copy opens offline and timestamped responses cannot be applied to a different cut. Test a new model with a representative sample before changing any defaults. Inspect the ZIP entries and extract a clean copy outside the source tree. Run the app from the extracted HTML, with network disabled. The private style test accepts `STYLE` pointing at a local style. Its screenshot and deck must remain outside source control.

Export the full narrated example in an interactive desktop browser as well. A headless browser can select a different encoder. The renderer requests software H.264 where supported, falls back to the default encoder when unavailable and stops if a queue or flush stalls. Check the saved movie's frame count and narration against the timeline.

## Private library

The `library` crate runs an `axum` server on IPv4 loopback backed by SQLite (`rusqlite`) and `askama` templates, keeping database compatibility with earlier installations. The data directory lives outside the source tree. Use a disposable directory (`BRIEF_STUDIO_HOME`) for development. The local import command accepts filesystem paths from the operator. The browser can only upload content or request an account-owned object by its ID.

* `rust/crates/library/src/media.rs` indexes movie files, validates timing, builds cover frames, streams byte ranges and samples source clips on request. A stored `device:inode:size:time` must match the file, except for the device number, which can change at every start of the computer.
* `rust/crates/library/src/moved.rs` implements `find-moved`. It looks for lost files by size, then compares the SHA-256, or the project and movie inside a production ZIP. It saves all new paths in one transaction and also works while the library runs.
* `rust/crates/library/src/handlers.rs` serves authenticated playback, uploads, per-cut notes, production ZIP ingestion, revisions and the editor bridge.
* `rust/crates/library/src/access.rs` and `auth.rs` enforce the route access matrix, session cookies, PBKDF2-SHA256 passwords and one-time activation tokens.
* `rust/crates/library/src/brand.rs` handles account styles. Use `brief-studio library set-brand` to seed an empty profile without overwriting a different default:

      brief-studio library set-brand /path/to/team.brief-style.json --user owner

* `rust/crates/library/src/cli.rs` implements `serve`, `open`, `init`, `import`, `set-brand` and `password`, and starts `find-moved`. Reset a forgotten password and revoke active sessions with:

      brief-studio library password --user owner

* `rust/crates/library/src/writing.rs` defines stage prompts, schema checks and operator-configured writer and narrator calls. Keep operator settings and voice caches out of version control. See [the operator guide](WRITING.md).
* `library/assets/` holds the browser bridge scripts and stylesheet served with the library editor. The portable build omits the bridge and blocks connections.

## Improvement cycle

1. Choose one concrete bottleneck such as time to first preview, unclear slide hierarchy, voice pacing or the number of steps to revise a cut. Record the baseline with the fictional example.
2. Add a failing check at the affected interface. Keep a compatible reader for existing projects. Try new tools against the same input.
3. Rerun the affected checks above. Include a reversal in which different choices lead under different assumptions. Listen to the rendered figures independently of the script. Record a reproducible error as a small fictional test, keeping original evidence and recordings private. Review a finished deck, narration and video at normal playback speed. Check the experience on both desktop and narrow screens.
4. Review every file in the exact release tree. Distribute only the explicitly built portable kit. Keep private inputs, test captures and service data outside version control.
5. Record the outcome, remaining limits and a rollback path. Only adopt a change that improves the selected measure and preserves the other checks. Repeat for the next bottleneck.

## Updating and rolling back

To update dependencies, edit the relevant `rust/crates/*/Cargo.toml` or `package.json`, refresh `rust/Cargo.lock` or `package-lock.json`, and run the verification commands above. Stop `brief-studio library serve` and copy the data directory (`~/.local/share/brief-studio`, or `BRIEF_STUDIO_HOME`) before installing a new binary. To roll back, stop the new binary and run the previous `brief-studio` binary with its matching data copy.

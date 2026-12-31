# Brief Studio 1.3

Start with **Brief Studio.html** in a current desktop Chrome or Edge browser. Use **New** for a clean project. The sample has five fictional scenes. It includes an AI-generated cover illustration and local synthetic speech.

Keep the downloaded **.brief.json** as the editable master. Each scene has a permanent ID. Reordering it moves its narration, image and notes together. Save separate files for each project and keep a copy before major edits. A PowerPoint edit does not flow back into the project. Make shared revisions in Studio and export again.

## Pick the right file

| Need | Export | What it contains |
|---|---|---|
| Leadership readout | Printable leadership brief | HTML with the decision, evidence, figures and sources. Use Print for PDF. |
| Presenter deck | PowerPoint | Native text, speaker notes with sources, editable charts with embedded Excel data and images |
| Fast screening | Narrated MP4 | 1080p30 H.264 with AAC when available, otherwise Opus. Check playback on the target device. |
| Timed comments | Review copy | Offline HTML with project title, video and scene timing. Return the downloaded feedback JSON through an approved channel. |
| Coauthor handoff | Save project | Editable source, media, branding and internal feedback |
| Internal review | Review ZIP | Project, deck, script, brief, timeline and review notes. Missing narration uses estimated timing. |
| Final master or local v2 | Production ZIP | Review files plus the video and a separate 48 kHz mono WAV |

The working ZIPs and source project are private by default. Review copies can still contain sensitive video. No accounts, uploads, telemetry or automatic model calls are required. Browser downloads go to the location set in your browser. Save explicitly before closing. If local HTML is blocked, use an approved device or ask your IT team about the format.

## Build the story

Start with the decision, audience and deadline. Give each scene one job. Put the evidence for a number in **Source or assumption**. For a comparison, label units and time period. For an estimate, state the assumption. End with the owner, timing and condition for the next decision.

Use **Writing tools** to prepare an optional prompt for an approved model. Replace the example project details with your own and add permitted evidence. Check the prompt before copying it. Paste the resulting JSON as a new draft. **Review** provides a separate critique prompt. Check every recommendation against the evidence. Keep private details out of unapproved tools.

Choose Cover, Key figure, Sequence, Bar chart, Exhibit or Decision. A chart takes two to four lines such as "Baseline,42" and "Target,25". Use nonnegative numbers, no thousands separators, and put units in the first body line. Use an exhibit for a complete screenshot. A cover image fills the right half and crops at the edges. Save a reusable style through **Brand**. A custom style uses white text, a light logo and a dark 16 by 9 background. Review contrast and cropping.

Use **Review → Compare drafts** with two saved projects based on the same evidence. The comparison shows the slide text and script in a common theme, shuffles the files and hides their names until you vote. Images and sound are omitted. A scorecard contains only the chosen files’ order and your votes. Keep a separate note of the filenames in selection order.

## Check the story before you render

Choose **Review → Read through**. Read the voiceover without looking at the slides. Put the first sentence and the last one together. Can someone who missed the meeting name the choice and say what would change the answer?

1. Pick the most serious objection. Let the next line answer it. If the proposed plan still works under one assumption and fails under another, say which condition makes the difference.
2. Open **Screen and source**. For each comparison, confirm the unit, time period, denominator, sign and which option leads. If the winner changes, use separate lines naming each outcome. A positive bar can hide a reversal.
3. Check estimates, exceptions and limits. Read “about” or “just over” along with the figure. Make sure a strict cutoff stays strict. If a percentage applies to the balance remaining after a change, say so.
4. **Show flagged scenes** narrows the list. **Edit scene** goes directly to that passage. The next review checks the current text. Existing notes stay in the project until you resolve them. **Export review** includes the warnings, script, screen text, chart values and sources. Keep the review private.
5. Mute the movie and check each slide. Play the sound alone, especially amounts, dates and proper names. Then watch the complete cut at normal speed.

The English checks catch some common mismatches. They cannot establish factual accuracy, compute the right answer or read external references. For numeric comparisons in your own project, put one excerpt on each source line, starting with a number in brackets, such as “[1] The log showed about 36 minutes.” Studio checks figures against those excerpts. Plain source names are also allowed.

## Narrate and revise

Use **Record** or **Import audio** per scene. Allow the microphone only when recording. If it is unavailable, use a supported local recording such as WAV or MP3. A script change flags the old recording. A visual change keeps the audio, so recheck any changed figures against the voiceover. Play all can preview incomplete scenes silently. Video exports require current recordings everywhere.

Each nonempty narration line is a beat. Generated audio carries beat timing. Imported recordings initially use timing estimates. In **Adjust cues**, play the clip and mark the start of each line in seconds. The headline starts immediately. Subsequent steps and bars appear near the corresponding spoken lines. Keep the editor open between exports to reuse unchanged video scenes. Reloading clears the video cache.

Review shows missing sources, unresolved notes, repeated lines and voice issues. Import each feedback file against the same cut before changing it. Duplicates are skipped. Resolve a note by checking it after the fix. Studio notes and v2 comments are separate. Save the updated project after importing or resolving feedback.

Keep individual recordings below three minutes, projects at 60 scenes or fewer and movie exports within ten minutes. Browser memory varies. Prefer focused cuts of a few minutes and split larger programs into chapters. Verify timing, the actual rendered PPTX, the audio and the full video before distribution. Automated checks cannot certify accuracy or approval.

When using the optional English Kokoro voice, common currency amounts are expanded for speech. The written script and slides keep the original figures. Regenerate any previously recorded line you want to update. Other currencies, local number conventions, abbreviations and uncommon names may need to be written out in the script. Listen before sharing.

## Optional local tools

These commands use the `brief-studio` program. It is not in this ZIP. Get the source from https://github.com/thetimmyman/brief-studio, install Rust 1.92 or later and run `cargo install --path rust/crates/library --locked` in that folder. Keep project inputs in their own private folder. Use a new output name for each run.

**Single-file shortcut.** Pass one saved project `.json` or Production `.zip` to `brief-studio`, or drop the file onto `brief-studio.exe` on Windows. A `.json` file creates `NAME voiced.json` beside the original (using Windows System.Speech on Windows, or the voice named in `~/.local/share/brief-studio/tools/narrator.json` on Linux and macOS). A `.zip` file creates a `NAME finished` folder beside the original using FFmpeg. Originals stay untouched, and existing outputs are never overwritten. Ctrl+C stops a command and removes its unfinished files.

    brief-studio draft.brief.json
    brief-studio production.zip

**Local voices.** Windows desktop voices use `--windows` with Windows PowerShell and System.Speech. For neural speech install `espeak-ng` (Linux: `espeak-ng` package; macOS: `brew install espeak-ng`; Windows: eSpeak NG installer) and supply local ONNX Runtime, Kokoro model and voice files (`--weights`, `--voices`, `--runtime`, or environment variables `KOKORO_MODEL`, `KOKORO_VOICES`, `KOKORO_RUNTIME`). `brief-studio` finds a standard `espeak-ng` installation automatically; set `--espeak` and `--espeak-data` (or `KOKORO_ESPEAK` and `KOKORO_ESPEAK_DATA`) only for a custom location. The example used Kokoro with the `am_michael` voice.

    brief-studio voice draft.brief.json voiced.json --windows
    brief-studio voice draft.brief.json voiced.json --weights model.onnx --voices voices.bin --runtime libonnxruntime.so --model am_michael --speed 1

Open voiced.json in the editor. Use `--only opening,decision` with the actual scene IDs to limit regeneration. The tool keeps matching manual recordings. Use `--replace` with `--only` to deliberately replace a manual recording. Generated speech lives in a private `.cache/speech` directory by the input. Use `--cache` to choose a stable private directory across revisions. Keep this cache out of handoffs.

**Finishing.** Install FFmpeg and ffprobe with libx264 and AAC support on PATH. Export the Production ZIP from the editor, then run

    brief-studio finish production.zip cut-01

Check final.mp4, slides.pptx and brief.html in the new folder. frames contains a still from the finished video for each scene. qa.json records duration, stream checks, measured levels and file hashes. The tool checks the deck against the project and normalizes speech before verifying the decoded AAC. Fix the underlying audio if it rejects an export. A successful check still requires human listening.

**Local version history.** Install v2 and Git, configure a local Git author and use a fresh dedicated folder name. Save only to a local, unlinked project. Keep private projects off hosted review services. Replace the quoted prompt and model with the actual nonsecret request and model used.

    brief-studio finish production.zip cut-02 --v2 dock-pilot --message "Revise closing ask" --prompt "Shorten the final slide" --model manual

The project lives in the Videos folder under your home directory. Run `v2 diff` there for side-by-side playback and drawings. Read `v2 comments` before editing. Open `src/project.brief.json` in Studio, save revisions outside that folder and export a new Production ZIP. Repeat `brief-studio finish` with the same `--v2` name and a fresh output directory. Add `--resolves c1` only for an addressed comment. The importer rejects unrelated folders and unsaved changes. If a local save fails, preserve the finished folder and inspect `v2 log` before retrying. Run `brief-studio rebuild` inside a saved v2 folder to remaster the saved video and WAV. New slide content requires a new export.

    brief-studio rebuild

**Automation.** With Node.js, Playwright for Node and its Chromium installed, `brief-studio produce` runs the same editor headlessly. It looks for `render.cjs` beside the program or up to three folders above it, so run it from a built checkout as `rust/target/release/brief-studio` and not as an installed copy. Set `CHROMIUM` to a compatible browser executable if needed. Node must be able to resolve `playwright`. The review command works without FFmpeg. The full command accepts the same v2 options as `brief-studio finish`.

    brief-studio produce draft.brief.json review.zip --review
    brief-studio produce voiced.json cut-03
    brief-studio produce draft.brief.json cut-04 --voice kokoro --weights model.onnx --voices voices.bin --runtime libonnxruntime.so --speaker am_michael

## Updating tools and models

Unzip the next release beside the old one, and keep a copy of the previous `brief-studio` binary before upgrading. Open a copy of an existing project and test the fictional example before switching. Preserve the old kit with important cuts. Format version 1 is independent of the app release. The editor rejects unknown format versions.

A writing model needs only the JSON example supplied in Writing tools. A reviewer can use the text prompt or watch the review copy. To change speech models, import a new recording or pass a trusted local executable adapter to `brief-studio voice` with `--adapter` and `--model`. The adapter receives one UTF-8 line on stdin, a new output WAV path in argv[1] and the model identifier in argv[2]. Write 24 kHz mono signed PCM16 WAV and exit zero. Use a versioned model identifier when model weights or dependencies change. The cache includes the exact line, adapter bytes and model ID. Built-in Kokoro also hashes both model files, language and speed. Never include executable commands or credentials in project JSON.

Other renderers can consume script.json, build/timeline.json and build/narration.wav from a production export. Times are in seconds, frame numbers start at zero and beat marks are b0, b1 and so on. The original project remains available for edits. Use approved local storage for the entire working folder.

# Brief Studio

Create a leadership brief, editable PowerPoint and narrated video from the same scenes. Keep the decision, evidence, script and feedback together as you revise. Work offline with one HTML file or run a private video library on your own computer.

| To do this | Start here |
| --- | --- |
| Try the editor or give it to a coworker | Extract **Brief-Studio.zip** from the [latest release](https://github.com/thetimmyman/brief-studio/releases/latest). Open **Brief Studio.html** in desktop Chrome or Edge. |
| Review past videos and save editable revisions | [Start a local library](#start-a-local-library). Each account has its own collection. |
| Draft from evidence or compare models | [Configure optional writing and voice tools](WRITING.md), or try **Review → Compare drafts** offline. |
| Generate narration, finish an MP4 or save to local v2 | Read the [production guide](GUIDE.md). |
| Change an exporter, renderer or voice model | See [maintaining the tools](MAINTAINING.md). |

## Try a first brief

1. Play the fictional dock scheduling example. Try changing the headline on the decision slide.
2. Choose **Export → PowerPoint**. The slide titles, speaker notes and chart data are editable. PowerPoint changes stay in that file.
3. Choose **New** to start your own brief. Set the audience and decision, then add a scene for each supporting point. Record or import the narration.
4. Save your project. Use **Review** to find missing voice recordings, long copy, open notes and missing sources. Use **Read through** to read the argument aloud, check the screen text against the cited source and jump to an edit. Verify the claims yourself.
5. Export a printable brief, a deck, an MP4 or an offline review copy. Use **Production ZIP for v2** for local finishing and version history.

The sample uses a generated illustration, fictional numbers and synthetic voice. No API key, subscription or cloud account is required. The portable editor only prepares prompts for you to copy. The library can also connect to explicitly configured tools.

## Start a local library

Use Python 3.11–3.14, Node.js with npm, FFmpeg and ffprobe. Run these commands in a checkout of this repository. On Windows use Python's py launcher and activate the virtual environment with `.venv\Scripts\activate`.

    python3 -m venv .venv
    source .venv/bin/activate
    python -m pip install --require-hashes -r requirements.txt
    PYO3_BUILD_EXTENSION_MODULE=1 cargo build --manifest-path native/Cargo.toml --release --locked
    cp native/target/release/libbrief_scenes.so library/brief_scenes.abi3.so
    npm ci --ignore-scripts --no-audit --no-fund
    python build.py --release
    python studio.py start

The library requires stable Rust and Python 3.11 or newer. The two native build
commands above are for Linux. On macOS copy `libbrief_scenes.dylib` to the same
destination. On Windows use PowerShell and run
`$env:PYO3_BUILD_EXTENSION_MODULE = "1"`, then the same Cargo command, then
`Copy-Item native/target/release/brief_scenes.dll library/brief_scenes.pyd`.
Rebuild when the crate changes. The portable editor needs no native module.

The browser opens a private setup file. Choose a password for **owner** within an hour. Keep the terminal open while you work. With the server running, use **python studio.py open** to reopen the library or refresh an expired first-time setup link. After setup, sign in at [the local address](http://127.0.0.1:8741/). Use Ctrl+C in the terminal to stop the app.

**Videos** shows a searchable gallery. Add a local H.264 MP4 up to 512 MB. The library stores a private copy. Choose **Add cut** on a video to keep multiple versions together. Select a cut, pause and write a timestamped note. Click its time to replay, resolve it or download the notes.

**New brief** opens the same editor as the portable kit. **Save revision** keeps a new snapshot under **Saved briefs**. **Download** writes a portable project file. Save before leaving the editor. When a video includes a timed script, **Draft from script** brings narration and notes into a new project. **Reuse scenes** adds a still and the mixed audio from each chapter. Review the boundaries and adjust captions and pacing. Still images cannot recover the original graphic objects. The soundtrack includes any music or background sound.

**My brand** in the account menu accepts a style saved from **Brand** in the editor. New projects use the account default unless you uncheck it. Existing files retain their style. Use **Brand** to apply your profile style to an existing project. Other accounts start without it. Logos and backgrounds travel with the project, deck, reader brief and movie.

**Export → Save video and slides to library** keeps the movie, editable source, timed script, slides, reader brief, voice track and production ZIP together. Add notes on the video, then choose **Edit with notes** to revise the original scenes. **Save next cut** keeps the previous movie available. A change to the source alone can share an identical video. Earlier source snapshots stay downloadable. Use **Add video → Import production ZIP** to bring a trusted portable export into the library. The movie is stored both for playback and in its ZIP. Keep room for both.

**Draft with** appears when the operator configures a writer for the owner. Pick an opening, generate a draft, inspect its sources and see revisions before accepting them. **Writing tools → Rewrite this slide** can help with a single change. **Generate voice** can add local speech when configured. [See setup, data handling and model comparisons](WRITING.md).

**Manage accounts** appears under the owner menu. Add a username, download its private one-time setup file and open it in a separate browser profile on the same computer. Choose a password within an hour. Disabling an account signs it out and keeps its work. Members cannot view one another’s libraries. The owner manages access without an in-app view of member files.

## Where the data goes

The server listens on IPv4 loopback. This application is for a trusted computer. Keep it off public networks. Accounts separate access within the app. Anyone with access to the operating system account or its backups may also have access to local data. Use separate operating system accounts or installations when that boundary matters.

The default data directory is **.local/share/brief-studio** in your home folder. Set **BRIEF_STUDIO_HOME** before running a command to use a different private directory outside the checkout. Keep it consistent when reopening the library. Protect the whole directory, including the database, signing key, setup file and uploaded movies. Stop the app before making a backup. Back up indexed originals separately. There is no hosted sync.

Only send the original portable ZIP to someone who wants to create their own briefs. It contains the standalone editor, a fictional example and optional local tools. Your library, downloads, working projects, brand files and final videos belong in private storage. Review copies contain the actual media. Never publish the contents of a working directory or a real project as a software release.

## Index existing cuts without copying them

The local command accepts a JSON file kept outside this repository. Use absolute paths. Include as many films and cuts as needed. The first cut supplies the cover image. Use a stable key for each film and an optional poster_at offset in seconds.

    [
      {
        "key": "dock-pilot",
        "title": "Dock scheduling",
        "collection": "Operations",
        "date": "2026-01-15",
        "cuts": [
          {
            "label": "Main",
            "path": "/absolute/path/to/film.mp4",
            "poster_at": 3,
            "chapters": [
              {"start": 0, "title": "Morning arrivals", "text": "Three deliveries often arrive together."}
            ]
          }
        ],
        "files": [
          {"label": "Slide deck", "path": "/absolute/path/to/slides.pptx"}
        ]
      }
    ]

Run **python studio.py init** for a fresh library, then **python studio.py import_library /absolute/path/to/catalog.json --user owner**. Import only trusted files. Reimporting identical bytes under the same key preserves notes. Distinct movies become separate cuts. Imports are additive. Removing an entry from the manifest leaves its old record in the library. Keep the indexed files in place. If an original moves, update the path and reimport. A changed file will not play under the previous cut's identity.

## Build the portable kit

Only Node.js, npm and Python are needed for a portable build. No account server is required.

    npm ci --ignore-scripts --no-audit --no-fund
    python3 build.py --release
    python3 tests/release.py "dist/Brief Studio.zip"

The browser uses bundled dependencies. See Notices.txt in the ZIP for their license texts.

# Use a local writer or narrator

The library can give its owner drafting, review and voice controls. Both integrations are optional and disabled by default. The portable editor can work offline, prepare prompts and compare two projects without running a model. Neither edition needs a subscription.

## Draft and review

1. In **Videos**, choose **Draft with** the configured writer. Try **Use fictional example** first. For real work, enter the audience, the requested decision and one source or constraint per line. State time periods, units and which figures are targets. Include dates, ownership, exceptions and stopping rules. Up to 80 source lines and 16,000 characters fit.
2. Choose a running time and add a writing direction. Try “Open with the unanswered question. Show the monthly comparison. Let the last line ask for a decision.”
3. **Draft and review** runs the passes in sequence. **Choose an opening first** lets you decide which angle to develop. A target of 45, 90 or 150 seconds produces 5, 8 or 12 slides. The recorded voice determines actual timing.
4. Use the arrows to check the slides, speaker notes and evidence. Compare a revision to the first draft when available. **Download review** includes source text and belongs with the private project. The model that wrote the draft also critiques it. Its suggestions can be wrong.
5. **Open editable draft** creates a new project. Studio attaches sources from your input and applies your chosen style. Review notes include open questions and flagged figures. Save a revision before making major changes.
6. To change one slide, select it, then **Writing tools → Rewrite this slide**. Check the displayed text and source. Describe the edit, review the result and choose whether to apply it. The chart, key figure, media and source stay in place. A changed script makes its existing recording stale.
7. If enabled, **Generate voice** can fill missing lines, update changed synthetic narration or voice one slide. Imported, microphone and captured movie audio stay protected. Remove an existing recording explicitly to replace it. Listen to names, numbers and abbreviations. Use **Adjust cues** if needed.
8. Confirm the claims, save a revision and use **Export → Save video and slides to library**. Return from the video with **Edit with notes**. For separate version history, download a production ZIP and follow the [finishing guide](GUIDE.md).

If a pass fails, **Resume** uses completed passes from this tab. Cancel prevents further requests. A pass already sent may finish. The writing session is temporary. Save the project and review before closing the tab.

## What gets sent

New drafts send only the text you enter, the selected duration, the generated plan, draft, review and text checks. A single-slide request sends your instruction plus that slide’s displayed text, layout, figures, narration text and source. The app does not attach the library, recordings, images, profile style, review notes or other slides. The narrator receives the requested script lines and voice choice. The app never treats model output as a program to execute.

Choose tools approved for your data. A locally running adapter can forward content elsewhere. Check its destination and logging before entering work information. Stored projects, exports, review files and cached speech can contain sensitive material. Keep the data folder private. The library’s accounts separate access inside the app on a trusted computer.

## Connect a local text model

The operator sets up tools outside the repository. The default tools directory is **~/.local/share/brief-studio/tools**. If you set **BRIEF_STUDIO_HOME**, create **tools** under that directory. Restrict the data directory to the OS account running the library. Leave it empty for manual writing.

For an already running local model service that accepts chat completions and JSON Schema on loopback, place an executable adapter at **tools/writer** (or copy **examples/loopback_writer.py** to **tools/writer.py** if Python is installed).

1. Place your trusted executable at **tools/writer** (preferred) or **tools/writer.py**.
2. Create **tools/writer.txt** containing a short display name, such as “Local writer”.
3. If using the loopback example, create **tools/writer.json** with the port and exact model identifier of the service you are authorized to use. Replace both placeholders below. The example accepts ports 1024–65535. It sends directly to the local chat completions endpoint, with no proxy, credentials or redirects.

       {"port":8080,"model":"your-local-model-id"}

4. Reload **Videos** as the owner. Try a fictional brief. Check each stage, slide order and final timing before using work material. If the service has a different protocol, use your own adapter.

Each request runs the trusted local **tools/writer** executable (or **tools/writer.py**) once, with **tools** as the working directory. Read one UTF-8 JSON object from stdin. Use its **stage**, **messages** and **schema**. Return only the JSON object matching the schema on stdout. The drafting stages are **plan**, **draft**, **review**, an optional **revise** and a fresh **proof** against the evidence. **scene** is a separate one-slide edit. Keep diagnostics and private inputs out of the response. The adapter has 270 seconds per pass. A failed pass does not silently switch services.

## Connect a local voice

Create **tools/narrator.json** with absolute paths on this machine. For built-in Kokoro speech, install `espeak-ng` locally (see the [production guide](GUIDE.md)) and supply your local Kokoro weights, voices file and ONNX Runtime library. Each speaker must exist in your voice bank. `espeak` and `espeak_data` are optional: `brief-studio` finds standard `espeak-ng` installs automatically, and only needs those keys if `espeak-ng` lives in a custom path.

    {
      "weights": "/path/to/model.onnx",
      "voices": "/path/to/voices.bin",
      "runtime": "/path/to/libonnxruntime.so",
      "speakers": [{"name":"Sample voice","model":"am_michael"}],
      "speed": 1.03
    }

Use a decimal speed from 1 to 1.5. For a different engine, replace **weights**, **voices** and **runtime** with **adapter**, the absolute path to a trusted local executable following the `brief-studio voice` protocol (add an optional **python** interpreter path only if the adapter is a Python script). A request may include up to 12,000 characters in total and 2,000 per scene. The local **speech** folder caches generated lines by input and model. A newly selected voice applies to subsequent generations. **Regenerate all eligible scenes** replaces generated voices and cue edits. Save a revision first.

Move the corresponding configuration out of **tools** and reload to disable a tool. Existing projects remain editable and keep any embedded voice.

## Direct the writing

A specific instruction gives a writer more to work with than a request to be creative. For example, try “Open with a short question naming the choices. Voice the strongest objection, then answer it using the source. Show exactly when the preferred option changes. Close with the question this group must answer.” Tailor the request to the actual evidence. A direction must never supply a missing fact.

**Review → Read through** checks current text in the library and the portable editor. The same checks inform drafting and single-slide proposals. Review the whole argument after editing one scene. Watch for claims like “always” when the data only covers a sample. Keep the right decision maker, exception, timing and next action together. Use the saved review file to record any corrections before comparing drafts.

## Compare a new model

Use the same fictional input, audience, requested decision and length for both drafts. Keep one untouched copy of each. **Review → Compare drafts** hides filenames, randomizes left and right, and shows both scripts in a common theme. Images, recordings, notes and account styles are omitted. Source wording can still identify a draft. Score evidence support, decision clarity, argument, opening, narration and which version you would present. Reveal the filenames after voting. Only file order and votes go into the downloaded scorecard. Record the original file selection order separately.

Repeat across different cases. Include a decision under uncertainty, a monthly comparison with a missing period, and a qualitative update without metrics. Check that no absent figure appears, the strictness of each limit is preserved, and proposals stay distinct from outcomes. Track time to an acceptable draft and manual corrections. Compare the actual slides and finished films for timing and delivery. Prefer a model only when its work holds up across the cases. A clean layout check cannot establish factual accuracy or creative quality.

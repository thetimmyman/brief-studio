/* Standalone viewer receives only the encoded movie, scene timing, display title and cut digest. */
const Feedback = (() => {
  async function fingerprint(p) {
    const material = JSON.stringify([
      p.brand,
      p.theme,
      p.style,
      p.scenes.map((s) => [
        s.id,
        s.layout,
        s.title,
        s.body,
        s.value,
        s.data,
        s.image,
        s.audio?.data,
        s.audio?.cues,
        s.audio?.seconds,
        s.say,
      ]),
    ]);
    const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(material));
    return Array.from(new Uint8Array(bytes), (v) => v.toString(16).padStart(2, "0")).join("");
  }
  function controls() {
    const get = (id) => document.getElementById(id);
    const video = get("video");
    const { scenes, cut } = JSON.parse(get("timing").textContent);
    const notes = [];
    let changed = false;
    function show() {
      get("send").disabled = !notes.length;
      get("list").replaceChildren();
      notes.forEach((n, i) => {
        const row = document.createElement("li"),
          jump = document.createElement("button"),
          remove = document.createElement("button");
        jump.textContent = n.time.toFixed(1) + "s";
        jump.onclick = () => {
          video.currentTime = n.time;
          video.pause();
        };
        remove.textContent = "Remove";
        remove.onclick = () => {
          notes.splice(i, 1);
          changed = true;
          show();
        };
        row.append(jump, " ", n.text, " ", remove);
        get("list").append(row);
      });
    }
    get("comment").onfocus = () => video.pause();
    get("add").onclick = () => {
      const text = get("comment").value.trim();
      if (!text) {
        get("comment").focus();
        return;
      }
      video.pause();
      const time = video.currentTime;
      const i = scenes.findLastIndex((t) => t <= time);
      notes.push({ time, scene: i, text });
      get("comment").value = "";
      changed = true;
      show();
    };
    get("send").onclick = () => {
      if (get("comment").value.trim()) get("add").click();
      const link = document.createElement("a");
      link.download = "feedback-" + cut.slice(0, 8) + ".json";
      link.href = URL.createObjectURL(
        new Blob([JSON.stringify({ version: 1, cut, notes, reviewer: get("by").value.trim() }, null, 2)], { type: "application/json" }),
      );
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 30000);
      changed = false;
    };
    window.onbeforeunload = (e) => {
      if (changed || get("comment").value.trim()) {
        e.preventDefault();
        e.returnValue = true;
      }
    };
    show();
  }
  async function viewer(p, movie) {
    const cut = await fingerprint(p);
    const scenes = Project.timeline(p, true).scenes.map((s) => s.start);
    const src = await uri(movie.blob);
    return (
      '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">' +
      "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; media-src data:; connect-src 'none'\">" +
      "<title>Review</title><style>body{font:16px/1.4 Arial,sans-serif;max-width:1000px;margin:2vh auto;padding:0 14px;color:#12283d;background:#f4f7fa}h1{font-size:23px}video{width:100%;background:#0b2139;max-height:58vh}button,input,textarea{font:inherit;padding:9px;border-radius:6px;border:1px solid #acbfcc}textarea{display:block;width:100%;box-sizing:border-box;margin:10px 0}button{cursor:pointer;background:white}button:disabled{opacity:.5}#send{background:#006655;color:white}li{margin-top:8px;overflow-wrap:anywhere}</style>" +
      "<h1>" +
      esc(p.title) +
      '</h1><video id="video" controls playsinline src="' +
      src +
      '"></video>' +
      "<p>Pause at the moment you want to discuss. Add a note, then download the feedback file and return it to the author through an approved channel.</p>" +
      '<input aria-label="Reviewer" id="by" maxlength="100" placeholder="Your name (optional)"><textarea aria-label="Note" id="comment" rows="2" maxlength="2000" placeholder="What should change?"></textarea>' +
      '<button id="add">Add timed note</button> <button id="send">Download feedback</button><ol id="list"></ol>' +
      '<script type="application/json" id="timing">' +
      JSON.stringify({ scenes, cut }) +
      "<\/script><script>(" +
      controls.toString() +
      ")()<\/script></html>"
    );
  }
  async function merge(p, reply) {
    if (reply?.version !== 1 || !Array.isArray(reply.notes) || typeof reply.reviewer !== "string")
      throw Error("Choose a feedback JSON file.");
    if ((await fingerprint(p)) !== reply.cut) throw Error("This feedback belongs to a different cut. Open the matching project first.");
    const scenes = Project.timeline(p, true).scenes;
    const entries = reply.notes.map(({ scene, time, text }) => {
      const sc = scenes[scene];
      if (
        !Number.isInteger(scene) ||
        !sc ||
        !Number.isFinite(time) ||
        time < sc.start ||
        time > sc.start + sc.dur + 0.05 ||
        typeof text !== "string" ||
        !text.trim() ||
        text.length > 2000
      )
        throw Error("Invalid feedback entry.");
      return { scene, at: time - sc.start, text: (reply.reviewer ? reply.reviewer + " — " : "") + text };
    });
    const added = [];
    for (const { scene, text, at } of entries) {
      const notes = p.scenes[scene].notes;
      if (!notes.some((n) => n.text === text && n.at === at)) {
        notes.push({ text, at, done: false });
        added.push(scene);
      }
    }
    return added;
  }
  return { viewer, merge };
})();

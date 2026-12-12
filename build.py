"""Assemble a standalone local app. Only explicitly named synthetic assets enter the kit."""

import base64
import hashlib
import json
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
DIST = ROOT / "dist"
DIST.mkdir(exist_ok=True)


def read(name):
    return (ROOT / name).read_text(encoding="utf-8")


def data(name, mime):
    return (
        f"data:{mime};base64," + base64.b64encode((ROOT / name).read_bytes()).decode()
    )


def bundle():
    sample = json.loads(read("sample.json"))
    timing = json.loads(read("example/timing.json"))
    sample["scenes"][0]["image"] = data("dock.jpg", "image/jpeg")
    for s in sample["scenes"]:
        key = s["id"]
        a = timing[key]
        if s["say"] != a["text"]:
            raise ValueError("Update demo voice for " + key)
        s["audio"] = dict(a, data=data(f"example/{key}.mp3", "audio/mpeg"))
    js = [
        "node_modules/pptxgenjs/dist/pptxgen.bundle.js",
        "node_modules/mp4-muxer/build/mp4-muxer.js",
        "project.js",
        "layout.js",
        "evidence.js",
        "outputs.js",
        "video.js",
        "feedback.js",
        "compare.js",
        "editor.js",
    ]
    scripts = "\n".join(
        "<script>\n" + read(n).replace("</script", r"<\/script") + "\n</script>"
        for n in js
    )
    notices = "\n\n".join(
        read("node_modules/" + f)
        for f in [
            "pptxgenjs/LICENSE",
            "jszip/LICENSE.markdown",
            "pako/LICENSE",
            "mp4-muxer/LICENSE",
        ]
    )
    html = (
        read("index.html")
        .replace("/* CSS */", read("style.css"))
        .replace("<!-- EXAMPLE -->", json.dumps(sample).replace("<", r"\u003c"))
        .replace("<!-- JS -->", scripts)
    )
    html += "\n<!--\n" + notices.replace("--", "- -") + "\n-->\n"
    (DIST / "Brief Studio.html").write_text(html, encoding="utf-8")
    (DIST / "Notices.txt").write_text(notices, encoding="utf-8")


def release():
    files = {
        "Brief Studio.html": DIST / "Brief Studio.html",
        "Notices.txt": DIST / "Notices.txt",
        "Start here.txt": ROOT / "Start here.txt",
        "Tools/voice.py": ROOT / "voice.py",
        "Tools/finish.py": ROOT / "finish.py",
        "Tools/README.md": ROOT / "GUIDE.md",
        "Tools/windows_voice.py": ROOT / "windows_voice.py",
        "Tools/Studio helper.py": ROOT / "Studio helper.py",
        "Tools/produce.py": ROOT / "produce.py",
        "Tools/render.cjs": ROOT / "render.cjs",
    }
    with zipfile.ZipFile(
        DIST / "Brief Studio.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9
    ) as z:
        for name, f in files.items():
            if f.is_symlink() or not f.is_file():
                raise ValueError(name)
            entry = zipfile.ZipInfo("Brief Studio/" + name, (2026, 1, 1, 0, 0, 0))
            z.writestr(
                entry,
                f.read_bytes(),
                compress_type=zipfile.ZIP_DEFLATED,
                compresslevel=9,
            )
    print(hashlib.sha256((DIST / "Brief Studio.zip").read_bytes()).hexdigest())


if __name__ == "__main__":
    import sys

    bundle()
    if "--release" in sys.argv:
        release()

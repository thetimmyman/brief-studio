"""Make a local H.264/AAC master from a Brief Studio production ZIP, optionally save to v2."""

import argparse
import hashlib
import io
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import wave
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

FILES = (
    "project.brief.json",
    "slides.pptx",
    "brief.html",
    "brief.md",
    "narration.txt",
    "review.md",
    "script.json",
    "build/timeline.json",
    "build/narration.wav",
    "preview.mp4",
)


def normalized(text):
    return " ".join(text.split())


def check_deck(path, project):
    """Read slide and notes XML after export. Test editability and speech parity."""
    with zipfile.ZipFile(path) as deck:
        slides = [
            n for n in deck.namelist() if re.fullmatch(r"ppt/slides/slide\d+\.xml", n)
        ]
        if len(slides) != len(project["scenes"]):
            raise ValueError("PowerPoint slide count differs from the project")
        for i, s in enumerate(project["scenes"], 1):
            slide = ET.fromstring(deck.read(f"ppt/slides/slide{i}.xml"))
            titles = [
                sp
                for sp in slide.findall(".//{*}sp")
                if sp.find(".//{*}cNvPr").get("name") == "Title"
            ]
            if len(titles) != 1 or normalized(
                " ".join(titles[0].itertext())
            ) != normalized(s["title"]):
                raise ValueError(f"Check the editable title on slide {i}")
            notes = ET.fromstring(deck.read(f"ppt/notesSlides/notesSlide{i}.xml"))
            cues = [
                normalized(" ".join(p.itertext()))
                for p in notes.findall(".//{*}p")
                if p.find(".//{*}buChar") is not None
            ]
            expected = [
                normalized(t)
                for field in ("say", "source")
                for t in s[field].splitlines()
                if t.strip()
            ]
            if cues != expected:
                raise ValueError(f"Check the narration and sources on slide {i}")
            if s["layout"] == "chart" and slide.find(".//{*}chart") is None:
                raise ValueError(f"Check the editable chart on slide {i}")


def stills(root, timeline):
    folder = root / "frames"
    folder.mkdir()
    checks = []
    for i, scene in enumerate(timeline["scenes"], 1):
        time = scene["start"] + scene["dur"] - min(0.35, scene["dur"] / 4)
        path = folder / f"{i:02d}.png"
        run(
            [
                "ffmpeg",
                "-nostdin",
                "-v",
                "error",
                "-ss",
                f"{time:.5f}",
                "-threads",
                "2",
                "-i",
                root / "final.mp4",
                "-frames:v",
                "1",
                "-threads",
                "1",
                path,
            ]
        )
        if not path.is_file() or not path.stat().st_size:
            raise ValueError("No review frame for scene " + str(i))
        checks.append(
            {
                "id": scene["id"],
                "time": round(time, 4),
                "frame": path.relative_to(root).as_posix(),
            }
        )
    return checks


def read_packet(path):
    with zipfile.ZipFile(path) as z:
        if any(z.namelist().count(k) != 1 for k in FILES):
            raise ValueError("Select the Production ZIP exported by Brief Studio.")
        if sum(z.getinfo(k).file_size for k in FILES) > 1_200_000_000:
            raise ValueError("Split this large project into sections.")
        project = json.loads(z.read("project.brief.json"))
        timeline = json.loads(z.read("build/timeline.json"))
        script = json.loads(z.read("script.json"))
        if project["version"] != 1 or timeline["fps"] != 30:
            raise ValueError("Unsupported project format")
        frames = 0
        seen = set()
        for s, t, spoken in zip(
            project["scenes"], timeline["scenes"], script["scenes"], strict=True
        ):
            key = s["id"]
            if (
                key in seen
                or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_-]{0,63}", key)
                or key != t["id"]
                or key != spoken["id"]
            ):
                raise ValueError("Inconsistent scene IDs")
            seen.add(key)
            beats = [x.strip() for x in s["say"].splitlines() if x.strip()]
            if (
                not beats
                or t["estimated"]
                or s["audio"]["text"] != s["say"]
                or [b["say"] for b in spoken["beats"]] != beats
                or [b["text"] for b in t["beats"]] != beats
            ):
                raise ValueError("Regenerate narration for " + key)
            if (
                t["frame"] != frames
                or not math.isclose(t["start"], frames / 30, abs_tol=1e-6)
                or t["frames"] != math.ceil((s["audio"]["seconds"] + 0.4) * 30)
                or not math.isclose(t["dur"], t["frames"] / 30, abs_tol=1e-6)
            ):
                raise ValueError("Timing mismatch in " + key)
            frames += t["frames"]
        if (
            not 0 < frames <= 18000
            or frames != timeline["frames"]
            or not math.isclose(frames / 30, timeline["total"], abs_tol=1e-6)
        ):
            raise ValueError("Inconsistent project duration")
        with z.open("build/narration.wav") as f, wave.open(f) as w:
            if w.getparams()[:4] != (1, 2, 48000, frames * 1600):
                raise ValueError("Voice track does not match the timeline")
        check_deck(io.BytesIO(z.read("slides.pptx")), project)
        return project, timeline


def run(args, cwd=None, *, timeout=None):
    return subprocess.run(
        args,
        cwd=cwd,
        timeout=timeout,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )


def probe(path):
    return json.loads(
        run(["ffprobe", "-v", "error", "-show_streams", "-of", "json", path]).stdout
    )["streams"]


def normalizer(voice):
    filt = "loudnorm=I=-16:TP=-2.5:LRA=11"
    scan = run(
        [
            "ffmpeg",
            "-nostdin",
            "-hide_banner",
            "-i",
            voice,
            "-af",
            filt + ":print_format=json",
            "-f",
            "null",
            "-",
        ]
    ).stderr
    readings = json.JSONDecoder().raw_decode(scan[scan.rindex("{") :])[0]
    for field in ("i", "tp", "lra", "thresh"):
        value = float(readings["input_" + field])
        if not math.isfinite(value):
            raise ValueError("No measurable narration")
        filt += f":measured_{field}={value}"
    offset = float(readings["target_offset"])
    filt += f":offset={offset},aresample=48000"
    # The peak constraint can leave dynamic speech below target even in two-pass mode.
    eb = run(
        [
            "ffmpeg",
            "-nostdin",
            "-hide_banner",
            "-i",
            voice,
            "-af",
            filt + ",ebur128=peak=true",
            "-f",
            "null",
            "-",
        ]
    ).stderr.split("Summary:")[-1]
    level = float(re.search(r"I:\s+(\S+) LUFS", eb)[1])
    gain = max(-3, min(3, -16 - level))
    return (
        filt
        + f",volume={gain:.2f}dB,alimiter=limit=0.76:level=disabled:attack=3:release=40:latency=1"
    )


def master(video, voice, timeline, dest):
    info = next(s for s in probe(video) if s["codec_type"] == "video")
    if (info["codec_name"], info["width"], info["height"], int(info["nb_frames"])) != (
        "h264",
        1920,
        1080,
        timeline["frames"],
    ):
        raise ValueError("Preview does not match the 1080p timeline")
    # Dynamic loudnorm can flush a partial block beyond the last video frame.
    samples = timeline["frames"] * 1600
    filters = (
        normalizer(voice)
        + f",apad=whole_len={samples},atrim=end_sample={samples},asetpts=N/SR/TB"
    )
    with tempfile.TemporaryDirectory(dir=dest.parent) as temp:
        target = Path(temp) / "master.mp4"
        run(
            [
                "ffmpeg",
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-threads",
                "2",
                "-i",
                video,
                "-i",
                voice,
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map_metadata",
                "-1",
                "-vf",
                "scale=in_range=auto:out_range=tv,format=yuv420p",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "16",
                "-threads",
                "2",
                "-r",
                "30",
                "-af",
                filters,
                "-ar",
                "48000",
                "-c:a",
                "aac",
                # Pin the coder. Some defaults can stall on pauses in synthetic speech.
                "-aac_coder",
                "twoloop",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
                target,
            ],
            timeout=max(180, math.ceil(timeline["total"] * 12)),
        )
        streams = probe(target)
        v, a = streams
        if (
            v["codec_name"],
            v["width"],
            v["height"],
            v["pix_fmt"],
            v["avg_frame_rate"],
            int(v["nb_frames"]),
            a["codec_name"],
            a["sample_rate"],
        ) != (
            "h264",
            1920,
            1080,
            "yuv420p",
            "30/1",
            timeline["frames"],
            "aac",
            "48000",
        ) or any(abs(float(x["duration"]) - timeline["total"]) > 0.04 for x in streams):
            raise ValueError(
                "Master failed checks. "
                + str(
                    [
                        {
                            k: x.get(k)
                            for k in (
                                "codec_name",
                                "width",
                                "height",
                                "pix_fmt",
                                "avg_frame_rate",
                                "nb_frames",
                                "sample_rate",
                                "duration",
                            )
                        }
                        for x in streams
                    ]
                )
            )
        eb = run(
            [
                "ffmpeg",
                "-nostdin",
                "-v",
                "info",
                "-i",
                target,
                "-vn",
                "-af",
                "ebur128=peak=true",
                "-f",
                "null",
                "-",
            ]
        ).stderr.split("Summary:")[-1]
        loudness = float(re.search(r"I:\s+(\S+) LUFS", eb)[1])
        peak = float(re.search(r"Peak:\s+(\S+) dBFS", eb)[1])
        if not -16.8 <= loudness <= -15.2 or peak > -1.6:
            raise ValueError(
                f"Review voice levels before delivery ({loudness} LUFS, {peak} dBTP)"
            )
        print(
            f"{timeline['frames']} frames, {timeline['total']:.2f}s, {loudness} LUFS, {peak} dBTP"
        )
        os.replace(target, dest)
        return {
            "frames": timeline["frames"],
            "seconds": timeline["total"],
            "lufs": loudness,
            "peak_dbtp": peak,
            "video": "H.264 1920x1080p30",
            "audio": "AAC 48000 Hz",
        }


def stamp(seconds):
    minutes, tenths = divmod(round(seconds * 10), 600)
    return f"{minutes}:{tenths / 10:04.1f}".removesuffix(".0")


def changes(old, new, timeline):
    previous = {s["id"]: (i, s) for i, s in enumerate(old.get("scenes", []))}
    style = any(old.get(k) != new.get(k) for k in ("brand", "theme", "style"))
    result = []
    for i, (s, t) in enumerate(zip(new["scenes"], timeline["scenes"], strict=True)):
        j, prior = previous.pop(s["id"], (None, {}))
        span = stamp(t["start"]) + "-" + stamp(t["start"] + t["dur"])
        title = " ".join(s["title"].split())
        if (
            style
            or i != j
            or any(
                s.get(k) != prior.get(k)
                for k in ("title", "value", "body", "layout", "data", "image")
            )
        ):
            result.append(f"{span} graphics src/project.brief.json: {title}")
        if prior and s.get("audio") != prior.get("audio"):
            result.append(
                f"{span} voice assets/generated/narration.wav: updated narration for {title}"
            )
    for _, s in previous.values():
        result.append(
            "video src/project.brief.json: removed " + " ".join(s["title"].split())
        )
    return result or [
        "video src/project.brief.json: refreshed cut and review materials"
    ]


def sha(file):
    with file.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def write_atomic(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(data)
    os.replace(f.name, path)


def save_version(root, project, timeline, args):
    base = (Path.home() / "Videos").resolve()
    if not re.fullmatch("[A-Za-z0-9][A-Za-z0-9_-]{0,79}", args.v2):
        raise ValueError(
            "Use a short folder name with letters, digits, hyphens or underscores"
        )
    dest = base / args.v2
    dest.mkdir(parents=True, exist_ok=True)
    if dest.is_symlink() or dest.resolve().parent != base:
        raise ValueError("Choose a dedicated local video folder")
    receipt = dest / "src/studio-files.json"
    old = {}
    if not any(dest.iterdir()):
        subprocess.run(["v2", "init"], cwd=dest, check=True)
    elif receipt.is_file() and (dest / ".v2").is_dir():
        if run(["git", "status", "--porcelain"], cwd=dest).stdout.strip():
            raise ValueError(
                "Unsaved work in v2. Preserve it before importing a new cut."
            )
        for rel, digest in json.loads(receipt.read_text()).items():
            path = dest / rel
            if (
                not path.resolve().is_relative_to(dest)
                or not path.is_file()
                or sha(path) != digest
            ):
                raise ValueError("Local changes to " + rel + ". Preserve them first.")
        old = json.loads((dest / "src/project.brief.json").read_bytes())
    else:
        raise ValueError("Choose an empty folder or a Brief Studio v2 project")
    files = {
        "src/project.brief.json": "project.brief.json",
        "src/timeline.json": "build/timeline.json",
        "src/brief.md": "brief.md",
        "src/brief.html": "brief.html",
        "src/review.md": "review.md",
        "src/script.json": "script.json",
        "assets/generated/narration.wav": "build/narration.wav",
        "assets/generated/preview.mp4": "preview.mp4",
        "out/final.mp4": "final.mp4",
        "out/slides.pptx": "slides.pptx",
        "src/qa.json": "qa.json",
    }
    for rel, source in files.items():
        write_atomic(dest / rel, (root / source).read_bytes())
    write_atomic(dest / "scripts/finish.py", Path(__file__).read_bytes())
    write_atomic(
        dest / "README.md",
        (
            "# "
            + " ".join(project["title"].split())
            + "\n\nLocal-only Brief Studio project. "
            "Open src/project.brief.json in Brief Studio to edit. Export another Production ZIP. "
            "Never upload work projects. Use v2 diff for feedback and v2 comments before revising.\n"
        ).encode(),
    )
    write_atomic(
        receipt,
        json.dumps(
            {
                rel: sha(dest / rel)
                for rel in [*files, "scripts/finish.py", "README.md"]
            },
            indent=2,
        ).encode(),
    )
    config = dest / ".v2/config.json"
    settings = json.loads(config.read_bytes())
    settings.update(
        render="out/final.mp4",
        assemble=("py" if os.name == "nt" else "python3")
        + " scripts/finish.py --rebuild",
    )
    write_atomic(config, json.dumps(settings, indent=2).encode())
    cmd = [
        "v2",
        "save",
        "-m",
        args.message,
        "--prompt",
        args.prompt,
        "--model",
        args.model,
        "--render",
        "out/final.mp4",
    ]
    for c in changes(old, project, timeline):
        cmd.extend(["--change", c])
    for comment in args.resolves:
        cmd.extend(["--resolves", comment])
    subprocess.run(cmd, cwd=dest, check=True)
    subprocess.run(["v2", "log"], cwd=dest, check=True)
    print("Review locally in", dest, "with v2 diff")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("packet", type=Path, nargs="?")
    parser.add_argument("output", type=Path, nargs="?")
    parser.add_argument(
        "--rebuild",
        action="store_true",
        help="Remaster saved media in the current Studio v2 folder",
    )
    parser.add_argument(
        "--v2", metavar="FOLDER", help="Local Studio project under Videos"
    )
    for arg in ("message", "prompt", "model"):
        parser.add_argument("--" + arg)
    parser.add_argument("--resolves", action="append", default=[])
    args = parser.parse_args()
    if args.rebuild:
        if not Path(".v2").is_dir() or not Path("src/studio-files.json").is_file():
            parser.error("Run inside your saved Studio project")
        stored = json.loads(Path("src/studio-files.json").read_text())
        if any(sha(Path(k)) != v for k, v in stored.items() if k != "out/final.mp4"):
            parser.error(
                "The saved inputs changed. Export a new Production ZIP to update slide visuals."
            )
        master(
            Path("assets/generated/preview.mp4"),
            Path("assets/generated/narration.wav"),
            json.loads(Path("src/timeline.json").read_bytes()),
            Path("out/final.mp4"),
        )
        return
    if not args.packet or not args.output or args.output.exists():
        parser.error("Supply a production ZIP and a new output folder")
    if args.v2 and not all(
        [args.message, args.prompt, args.model, shutil.which("v2"), shutil.which("git")]
    ):
        parser.error(
            "For local v2, install git and v2, then specify --message, --prompt and --model"
        )
    if not all(shutil.which(k) for k in ("ffmpeg", "ffprobe")):
        parser.error("Install FFmpeg and ffprobe on PATH")
    project, timeline = read_packet(args.packet)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as d:
        root = Path(d) / "cut"
        (root / "build").mkdir(parents=True)
        with zipfile.ZipFile(args.packet) as z:
            for k in FILES:
                with z.open(k) as src, (root / k).open("xb") as dest:
                    shutil.copyfileobj(src, dest)
        stats = master(
            root / "preview.mp4",
            root / "build/narration.wav",
            timeline,
            root / "final.mp4",
        )
        stats.update(
            review_frames=stills(root, timeline),
            sha256=sha(root / "final.mp4"),
            project_sha256=sha(root / "project.brief.json"),
        )
        (root / "qa.json").write_text(json.dumps(stats, indent=2))
        root.rename(args.output)
    print("Private working folder", args.output)
    if args.v2:
        save_version(args.output, project, timeline, args)


if __name__ == "__main__":
    try:
        main()
    except subprocess.TimeoutExpired:
        sys.exit(
            "The final encode timed out. The source packet is unchanged. Check FFmpeg and try a shorter cut."
        )
    except subprocess.CalledProcessError as e:
        sys.exit((e.stderr or "Command failed. Check the output above.")[-1000:])
    except (ValueError, OSError, KeyError, zipfile.BadZipFile) as e:
        sys.exit(str(e))

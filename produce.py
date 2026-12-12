"""Optional one-command production. Requires the bundled editor and Playwright for Node.js."""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument(
        "output",
        type=Path,
        help="New private output directory, or a .zip file with --review",
    )
    parser.add_argument("--editor", type=Path)
    parser.add_argument(
        "--review",
        action="store_true",
        help="Build slides and review packet without generating speech or video",
    )
    parser.add_argument(
        "--voice",
        choices=("kokoro", "windows", "adapter"),
        help="Generate narration locally before rendering",
    )
    parser.add_argument("--adapter", type=Path)
    parser.add_argument("--speaker", help="Installed voice name or model identifier")
    parser.add_argument("--weights", default=os.getenv("KOKORO_MODEL"))
    parser.add_argument("--voices", default=os.getenv("KOKORO_VOICES"))
    parser.add_argument("--speed", default="1.0")
    parser.add_argument("--only")
    parser.add_argument("--cache", type=Path)
    parser.add_argument("--v2", metavar="FOLDER")
    parser.add_argument("--message")
    parser.add_argument("--model")
    parser.add_argument("--prompt")
    parser.add_argument("--resolves", action="append", default=[])
    args = parser.parse_args()
    editor = args.editor or ROOT.parent / "Brief Studio.html"
    if not args.editor and not editor.is_file():
        editor = ROOT / "dist" / "Brief Studio.html"
    if not editor.is_file() or not args.project.is_file():
        parser.error(
            "Choose a saved .brief.json file and a built Brief Studio.html editor."
        )
    if args.output.exists():
        parser.error("Use a fresh output name.")
    if args.review and (args.voice or args.v2 or args.output.suffix.lower() != ".zip"):
        parser.error(
            "A review needs a .zip destination and skips voice generation and v2."
        )
    if not args.review and not all(shutil.which(x) for x in ("ffmpeg", "ffprobe")):
        parser.error("Install FFmpeg and ffprobe for final masters.")
    if args.v2 and not all(
        [args.message, args.model, args.prompt, shutil.which("git"), shutil.which("v2")]
    ):
        parser.error("v2 requires git, v2, --message, --model and --prompt.")
    if not shutil.which("node"):
        parser.error("Install Node.js with Playwright, or use the browser editor.")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        source = args.project
        if args.voice:
            source = Path(tmp) / "voiced.json"
            cmd = [
                sys.executable,
                ROOT / "voice.py",
                args.project,
                source,
                "--speed",
                args.speed,
            ]
            if args.voice == "kokoro":
                if not args.weights or not args.voices:
                    parser.error(
                        "Set --weights and --voices to your local Kokoro files."
                    )
                cmd += [
                    "--weights",
                    args.weights,
                    "--voices",
                    args.voices,
                    "--model",
                    args.speaker or "am_michael",
                ]
            elif args.voice == "windows":
                cmd += [
                    "--adapter",
                    ROOT / "windows_voice.py",
                    "--model",
                    args.speaker or "default",
                ]
            else:
                if not args.adapter or not args.speaker:
                    parser.error("Provide --adapter and --speaker.")
                cmd += ["--adapter", args.adapter, "--model", args.speaker]
            if args.only:
                cmd += ["--only", args.only]
            if args.cache:
                cmd += ["--cache", args.cache]
            subprocess.run(cmd, check=True)
        packet = args.output if args.review else Path(tmp) / "production.zip"
        subprocess.run(
            ["node", ROOT / "render.cjs", editor, source, packet]
            + (["--review"] if args.review else []),
            check=True,
        )
        if args.review:
            return
        cmd = [sys.executable, ROOT / "finish.py", packet, args.output]
        if args.v2:
            cmd += [
                "--v2",
                args.v2,
                "--message",
                args.message,
                "--model",
                args.model,
                "--prompt",
                args.prompt,
            ]
            for c in args.resolves:
                cmd += ["--resolves", c]
        try:
            subprocess.run(cmd, check=True)
        except subprocess.CalledProcessError:
            # Preserve the exact browser outputs if the media tools or local save failed.
            with tempfile.NamedTemporaryFile(
                prefix="recovery-", suffix=".zip", dir=args.output.parent, delete=False
            ) as out:
                with packet.open("rb") as src:
                    shutil.copyfileobj(src, out)
                print("Recovery packet:", out.name, file=sys.stderr)
            raise


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as err:
        sys.exit(err.returncode)

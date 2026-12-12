"""Add local narration to a saved project. Model paths and executables stay outside the project."""

import argparse
import base64
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

RATE = 24000


# Keep the project text intact. Many English phonemizers read the sign
# first ("dollar twenty") and can turn thousands into decimal amounts.
_MONEY = re.compile(
    r"(?<![\w$€£])(?P<sign>[-−]?)(?P<unit>[$€£])[ \t]*"
    r"(?P<amount>(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)"
    r"(?P<scale>[ \t]*(?:thousand|million|billion|[kmb]))?(?!\w|[.,]\d)",
    re.IGNORECASE,
)
_UNITS = {
    "$": ("dollar", "dollars", "cent", "cents"),
    "€": ("euro", "euros", "cent", "cents"),
    "£": ("pound", "pounds", "penny", "pence"),
}
_SCALES = {"k": "thousand", "m": "million", "b": "billion"}


def speech_line(text):
    """Pronounce standard English money amounts. Leave other conventions intact."""

    def expand(match):
        amount = match["amount"]
        one, many, minor, minors = _UNITS[match["unit"]]
        sign = "minus " if match["sign"] else ""
        if match["scale"]:
            suffix = match["scale"].strip().lower()
            return f"{sign}{amount} {_SCALES.get(suffix, suffix)} {many}"
        whole, _, digits = amount.partition(".")
        if len(digits) > 2 or len(whole) > 24:
            return match[0]
        number = int(whole.replace(",", ""))
        cents = int(digits.ljust(2, "0"))
        parts = []
        if number or not cents:
            parts.append(f"{number:,} {one if number == 1 else many}")
        if cents:
            parts.append(f"{cents} {minor if cents == 1 else minors}")
        return sign + " and ".join(parts)

    text = re.sub(r"([$€£]\d[\d,.]*)[-–](?=[$€£]\d)", r"\1 to ", text)
    return _MONEY.sub(expand, text)


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def wav_bytes(samples):
    out = io.BytesIO()
    with wave.open(out, "wb") as w:
        w.setparams((1, 2, RATE, 0, "NONE", ""))
        w.writeframes(samples)
    return out.getvalue()


def decode(data):
    with wave.open(io.BytesIO(data)) as w:
        if w.getparams()[:3] != (1, 2, RATE) or not 0 < w.getnframes() <= RATE * 180:
            raise ValueError(
                "Expected 24 kHz mono signed PCM16 WAV, up to three minutes"
            )
        raw = w.readframes(w.getnframes())
        if len(raw) != w.getnframes() * 2 or not any(raw):
            raise ValueError("Empty or truncated voice")
        return raw


def narrator(args):
    if args.adapter:
        key = ["python-v1", digest(args.adapter), args.model]

        def generate(text):
            with tempfile.TemporaryDirectory() as folder:
                dest = Path(folder) / "beat.wav"
                subprocess.run(
                    [
                        sys.executable,
                        str(args.adapter.resolve()),
                        str(dest),
                        args.model,
                    ],
                    input=text.encode(),
                    check=True,
                    timeout=180,
                )
                return dest.read_bytes()

        return key, generate
    if not args.weights or not args.voices:
        raise ValueError(
            "Supply local Kokoro --weights and --voices or an explicit --adapter"
        )
    key = [
        "kokoro-v1",
        digest(args.weights),
        digest(args.voices),
        args.model,
        args.speed,
        args.language,
    ]
    engine = None

    def generate(text):
        nonlocal engine
        import numpy as np

        if engine is None:
            from kokoro_onnx import Kokoro

            engine = Kokoro(str(args.weights), str(args.voices))
        x, rate = engine.create(
            text, voice=args.model, speed=args.speed, lang=args.language
        )
        active = np.flatnonzero(np.abs(x) > 0.006)
        if not len(active) or rate != RATE:
            raise ValueError("No usable Kokoro speech")
        x = x[max(0, active[0] - 1200) : active[-1] + 1920]
        return wav_bytes((np.clip(x, -1, 1) * 32767).astype("<i2").tobytes())

    return key, generate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--weights", type=Path)
    parser.add_argument("--voices", type=Path)
    parser.add_argument(
        "--adapter",
        type=Path,
        help="Trusted Python adapter. Reads UTF-8 stdin, writes WAV to argv[1], model in argv[2]",
    )
    parser.add_argument("--model", default="af_heart")
    parser.add_argument("--language", default="en-us")
    parser.add_argument("--speed", type=float, default=1.045)
    parser.add_argument(
        "--cache", type=Path, help="Private local directory for this project's speech"
    )
    parser.add_argument("--only", help="Comma-separated scene IDs")
    parser.add_argument(
        "--replace", action="store_true", help="Replace even matching recordings"
    )
    args = parser.parse_args()
    if args.output.exists():
        parser.error("Choose a new output name to preserve previous versions.")
    if not 1 <= args.speed <= 1.5:
        parser.error("Use a speed between 1 and 1.5")
    project = json.loads(args.input.read_text(encoding="utf-8"))
    if project.get("version") != 1:
        parser.error("Unsupported project version")
    ids = [s["id"] for s in project["scenes"]]
    only = set(args.only.split(",")) if args.only else set(ids)
    if not only or only - set(ids) or len(set(ids)) != len(ids):
        parser.error("Check scene IDs")
    cache = args.cache or args.input.parent / ".cache" / "speech"
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    key, generate = narrator(args)
    provider = (
        key[0]
        + "/"
        + args.model
        + "/"
        + hashlib.sha256(json.dumps(key).encode()).hexdigest()[:12]
    )
    count = hits = 0
    for s in project["scenes"]:
        if s["id"] not in only:
            continue
        text = s.get("say", "")
        old = s.get("audio", {})
        if old and not args.replace:
            if old.get("provider") in ("Imported", "Microphone"):
                if old.get("text") == text:
                    continue
                parser.error(
                    "Manual recording changed. Record again or use --only with --replace."
                )
            if old.get("text") == text and old.get("provider") == provider:
                continue
        if not text.strip():
            parser.error("Add narration to " + s["id"])
        samples = bytearray(bytes(round(0.22 * RATE) * 2))
        cues = []
        for line in (x.strip() for x in text.splitlines() if x.strip()):
            if cues:
                samples.extend(bytes(round(0.38 * RATE) * 2))
            cues.append(len(samples) / (2 * RATE))
            if not args.adapter and args.language.lower().startswith("en"):
                line = speech_line(line)
            file = cache / (
                hashlib.sha256(json.dumps([key, line]).encode()).hexdigest() + ".wav"
            )
            if file.exists():
                data = decode(file.read_bytes())
                hits += 1
            else:
                wav = generate(line)
                data = decode(wav)
                with tempfile.NamedTemporaryFile(dir=cache, delete=False) as f:
                    f.write(wav)
                os.replace(f.name, file)
                count += 1
            samples.extend(data)
        seconds = len(samples) / (2 * RATE)
        if seconds > 180:
            parser.error("Split long scene " + s["id"])
        s["audio"] = {
            "provider": provider,
            "text": text,
            "seconds": seconds,
            "cues": cues,
            "data": "data:audio/wav;base64,"
            + base64.b64encode(wav_bytes(samples)).decode(),
        }
        print(s["id"], round(seconds, 2), "seconds", flush=True)
    content = json.dumps(project, ensure_ascii=False, indent=2)
    with args.output.open("x", encoding="utf-8") as f:
        f.write(content)
    print(f"{count} generated beats, {hits} reused from cache")


if __name__ == "__main__":
    main()

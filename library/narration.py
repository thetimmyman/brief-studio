"""Run the existing voice tool on selected narration lines, without the rest of the project."""

import json
import os
import subprocess
import tempfile
from pathlib import Path
from threading import Lock

from django.conf import settings
from django.contrib.auth.decorators import login_required
from django.http import Http404, JsonResponse
from django.views.decorators.http import require_POST

from .writing import plain

busy = Lock()


def options(user):
    if not user.is_staff:
        return None
    try:
        config = json.loads(
            (settings.DATA / "tools" / "narrator.json").read_text("utf-8")
        )
        files = (
            ["python", "adapter"]
            if "adapter" in config
            else ["python", "weights", "voices"]
        )
        for key in files:
            path = Path(config[key])
            if not path.is_absolute() or not path.is_file():
                return None
        speakers = config.get("speakers") or [config]
        if not isinstance(speakers, list) or len(speakers) > 20:
            return None
        config["choices"] = [
            (plain(s["name"], 50), plain(s["model"], 120)) for s in speakers
        ]
        if not 1 <= float(config.get("speed", 1)) <= 1.5:
            return None
        return config
    except (ValueError, KeyError, OSError, TypeError, RecursionError):
        return None


def generate(lines, config, speaker):
    with tempfile.TemporaryDirectory(dir=settings.DATA) as temp:
        work = Path(temp)
        source = work / "input.json"
        result = work / "voiced.json"
        scenes = [{"id": f"s{i}", "say": text} for i, text in enumerate(lines, 1)]
        source.write_text(
            json.dumps({"version": 1, "scenes": scenes}), encoding="utf-8"
        )
        args = [
            config["python"],
            str(settings.ROOT / "voice.py"),
            str(source),
            str(result),
            "--model",
            config["choices"][speaker][1],
            "--cache",
            str(settings.DATA / "speech"),
            "--speed",
            str(config.get("speed", 1)),
        ]
        if "adapter" in config:
            args.extend(["--adapter", config["adapter"]])
        else:
            args.extend(["--weights", config["weights"], "--voices", config["voices"]])
        subprocess.run(
            args,
            cwd=work,
            check=True,
            timeout=240,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env={**os.environ, "OMP_NUM_THREADS": "2", "OPENBLAS_NUM_THREADS": "1"},
        )
        return [
            s["audio"] for s in json.loads(result.read_text(encoding="utf-8"))["scenes"]
        ]


@login_required
@require_POST
def narrate(request):
    config = options(request.user)
    if not config:
        raise Http404
    try:
        if request.content_type != "application/json" or len(request.body) > 96000:
            raise ValueError
        data = json.loads(request.body)
        if (
            not isinstance(data, dict)
            or not isinstance(data.get("lines"), list)
            or not 1 <= len(data["lines"]) <= 60
        ):
            raise ValueError
        lines = data["lines"]
        for text in lines:
            plain(text, 2000)
        speaker = data.get("speaker", 0)
        if (
            sum(map(len, lines)) > 12000
            or type(speaker) is not int
            or not 0 <= speaker < len(config["choices"])
        ):
            raise ValueError
    except (ValueError, RecursionError):
        return JsonResponse(
            {
                "error": "Choose a voice and supply up to 12,000 characters, at most 2,000 per scene."
            },
            status=400,
        )
    if not busy.acquire(blocking=False):
        return JsonResponse(
            {"error": "Another narration is running. Try again once it finishes."},
            status=409,
        )
    try:
        return JsonResponse({"audio": generate(lines, config, speaker)})
    except (ValueError, OSError, subprocess.SubprocessError, KeyError):
        return JsonResponse(
            {
                "error": "Voice generation failed. Check your local voice settings or try a shorter script."
            },
            status=502,
        )
    finally:
        busy.release()

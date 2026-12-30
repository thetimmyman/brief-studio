"""A new exhibit draft from timed source material, without modifying the movie."""

import base64
import subprocess

from django.contrib.auth.decorators import login_required
from django.http import JsonResponse
from django.views.decorators.http import require_POST

from .brief_scenes import RATE, sound, timeline
from .editor import script_project
from .importing import run
from .views import original, owned_cut


def embedded(mime, data):
    return f"data:{mime};base64," + base64.b64encode(data).decode("ascii")


def rebuild(cut):
    draft = script_project(cut)
    starts = [chapter["start"] for chapter in cut.chapters]
    timeline(starts, cut.seconds)
    # Check the indexed master before and after sampling. Only operator-indexed
    # cuts with a real timeline are eligible. Capture no external references.
    with original(cut):
        base = [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-threads",
            "1",
            "-f",
            "mov",
        ]
        pcm = run(
            [
                *base,
                "-i",
                cut.path,
                "-map",
                "0:a:0",
                "-vn",
                "-ac",
                "1",
                "-ar",
                str(RATE),
                "-t",
                str(cut.seconds),
                "-f",
                "s16le",
                "pipe:1",
            ],
            timeout=70,
        )
        marks = timeline(starts, cut.seconds, len(pcm) // 2)
        for i, scene in enumerate(draft["scenes"]):
            a, b = marks[i : i + 2]
            instant = (a + 0.76 * (b - a)) / RATE
            image = run(
                [
                    *base,
                    "-ss",
                    str(instant),
                    "-i",
                    cut.path,
                    "-map",
                    "0:v:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=1280:720:force_original_aspect_ratio=decrease",
                    "-q:v",
                    "3",
                    "-threads",
                    "1",
                    "-f",
                    "image2pipe",
                    "-c:v",
                    "mjpeg",
                    "pipe:1",
                ]
            )
            if not image:
                raise ValueError("Missing reference frame")
            if len(scene["title"]) > 34:
                scene["title"] = (
                    cut.chapters[i]["title"]
                    if len(cut.chapters[i]["title"]) <= 34
                    else f"Scene {i + 1}"
                )
            scene["title"] = scene["title"].rstrip(".") or f"Scene {i + 1}"
            chapter = cut.chapters[i]
            caption = next(
                (
                    line
                    for line in scene["say"].splitlines()
                    if 5 <= len(line) <= 53 and line.rstrip(".") != scene["title"]
                ),
                None,
            )
            scene["body"] = caption or f"{cut.film.title[:36]} · {chapter['time']}"
            scene.update(
                layout="image",
                image=embedded("image/jpeg", image),
                audio=sound(pcm, a, b, scene["say"]),
            )
    with original(cut):
        return draft


@login_required
@require_POST
def scenes(request, pk):
    cut = owned_cut(request, pk)
    if not cut.chapters or len(cut.chapters) > 60:
        return JsonResponse({"error": "This cut needs a timed script."}, status=400)
    try:
        return JsonResponse(rebuild(cut))
    except (ValueError, OSError, subprocess.SubprocessError):
        return JsonResponse(
            {
                "error": "Could not extract a complete recording and image for each chapter. Try drafting from the text."
            },
            status=400,
        )

"""A new exhibit draft from timed source material, without modifying the movie."""

import base64
import io
import subprocess
import wave

from django.contrib.auth.decorators import login_required
from django.http import JsonResponse
from django.views.decorators.http import require_POST

from .editor import script_project
from .importing import run
from .views import original, owned_cut

RATE = 24000


def embedded(mime, data):
    return f"data:{mime};base64," + base64.b64encode(data).decode("ascii")


def sound(pcm, first, last, text):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as track:
        track.setnchannels(1)
        track.setsampwidth(2)
        track.setframerate(RATE)
        track.writeframes(pcm[2 * first : 2 * last])
    return {
        "data": embedded("audio/wav", buf.getvalue()),
        "text": text,
        "seconds": (last - first) / RATE,
        "provider": "Movie soundtrack",
        "cues": [],
    }


def rebuild(cut):
    draft = script_project(cut)
    marks = [round(chapter["start"] * RATE) for chapter in cut.chapters]
    marks[0] = 0
    marks.append(round(cut.seconds * RATE))
    if cut.seconds + 0.45 * len(draft["scenes"]) > 600 or any(
        not 0 < b - a <= 180 * RATE for a, b in zip(marks, marks[1:])
    ):
        raise ValueError("Split long chapters before bringing in media")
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
        if abs(len(pcm) // 2 - marks[-1]) > RATE // 4:
            raise ValueError("Movie and soundtrack duration differ")
        marks[-1] = len(pcm) // 2
        for i, scene in enumerate(draft["scenes"]):
            a, b = marks[i : i + 2]
            if not 0 < b - a <= 180 * RATE:
                raise ValueError("Check the final cue.")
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

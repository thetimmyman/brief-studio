"""Index local masters by reference. No web request can supply an index path."""

import hashlib
import json
import math
import subprocess
from datetime import date
from pathlib import Path

from django.db import transaction

from .models import Attachment, Cut, Film


def fingerprint(stat):
    return f"{stat.st_dev}:{stat.st_ino}:{stat.st_size}:{stat.st_mtime_ns}"


def identify(path):
    path = Path(path).expanduser().resolve(strict=True)
    if not path.is_file():
        raise ValueError("Select a regular file.")
    with path.open("rb") as f:
        original = fingerprint(path.stat())
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    if fingerprint(path.stat()) != original:
        raise ValueError("A source changed. Retry when the export is complete.")
    return path, original, digest


def run(args, timeout=35):
    return subprocess.run(
        args,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
        timeout=timeout,
    ).stdout


def inspect_movie(path):
    # Restrict the media readers to local MP4 containers.
    info = json.loads(
        run(
            [
                "ffprobe",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-f",
                "mov",
                "-select_streams",
                "v:0",
                "-show_entries",
                "format=duration:stream=width,height,codec_name",
                "-of",
                "json",
                path,
            ]
        )
    )
    if not info.get("streams") or "duration" not in info.get("format", {}):
        raise ValueError("Choose a video with a duration.")
    stream = info["streams"][0]
    seconds = float(info["format"]["duration"])
    if (
        not math.isfinite(seconds)
        or not 0 < seconds <= 24 * 3600
        or not 0 < stream["width"] * stream["height"] <= 33554432
    ):
        raise ValueError("Check the video duration and dimensions.")
    if stream["codec_name"] != "h264":
        raise ValueError("Choose an H.264 MP4 for browser playback.")
    return {"seconds": seconds, "width": stream["width"], "height": stream["height"]}


def thumbnail(path, seconds, offset):
    t = (
        min(seconds * 0.5, 4.3)
        if offset is None
        else min(max(0, float(offset)), seconds * 0.96)
    )
    return run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-ss",
            str(t),
            "-threads",
            "1",
            "-f",
            "mov",
            "-i",
            path,
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-vf",
            "scale=640:360:force_original_aspect_ratio=decrease,pad=640:360:(ow-iw)/2:(oh-ih)/2",
            "-q:v",
            "4",
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "-",
        ]
    )


def chapters(items, duration):
    result = []
    for i, item in enumerate(items):
        start = float(item["start"])
        if not 0 <= start < duration or (i and start <= result[-1]["start"]):
            raise ValueError("Chapters must be in order and inside the cut.")
        result.append(
            {
                "title": str(item["title"])[:150],
                "start": start,
                "text": str(item.get("text", "")),
                "time": f"{int(start) // 60}:{int(start) % 60:02d}",
            }
        )
    return result


def index_film(owner, record):
    title = record["title"].strip()
    if not title or len(title) > 180 or not record["cuts"]:
        raise ValueError("Provide a title and at least one cut.")
    cuts = []
    docs = []
    key = record.get("key")
    for rank, item in enumerate(record["cuts"]):
        path, stamp, digest = identify(item["path"])
        if item.get("sha256", digest) != digest:
            raise ValueError("The master does not match the recorded version.")
        key = key or digest
        info = inspect_movie(path)
        story = chapters(item.get("chapters", []), info["seconds"])
        previous = Cut.objects.filter(
            film__owner=owner, film__key=key, digest=digest, fingerprint=stamp
        ).first()
        poster = (
            previous.poster
            if previous and previous.poster and "poster_at" not in item
            else thumbnail(path, info["seconds"], item.get("poster_at"))
        )
        if not poster:
            raise ValueError("Could not read a video frame.")
        if fingerprint(path.stat()) != stamp:
            raise ValueError("The master changed during import.")
        cuts.append(
            (
                digest,
                dict(
                    path=str(path),
                    fingerprint=stamp,
                    rank=rank,
                    label=item["label"],
                    poster=poster,
                    version=item.get("version", ""),
                    chapters=story,
                    **info,
                ),
            )
        )
    for rank, item in enumerate(record.get("files", [])):
        path, stamp, digest = identify(item["path"])
        if path.suffix.lower() not in {
            ".pdf",
            ".pptx",
            ".srt",
            ".vtt",
            ".docx",
            ".zip",
            ".json",
        }:
            raise ValueError("Unsupported companion file.")
        docs.append(
            (
                digest,
                dict(path=str(path), fingerprint=stamp, rank=rank, label=item["label"]),
            )
        )
    with transaction.atomic():
        film, _ = Film.objects.update_or_create(
            owner=owner,
            key=key,
            defaults={
                "title": title,
                "collection": record.get("collection", ""),
                "date": date.fromisoformat(record["date"]),
            },
        )
        for model, items in [(Cut, cuts), (Attachment, docs)]:
            for digest, fields in items:
                model.objects.update_or_create(
                    film=film, digest=digest, defaults=fields
                )
    return film

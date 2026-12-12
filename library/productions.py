"""Keep one rendered movie, its exact source, slides and narration together."""

import hashlib
import json
import math
import shutil
import subprocess
import uuid
import wave
import zipfile
from datetime import date
from pathlib import Path
from tempfile import SpooledTemporaryFile
from xml.etree import ElementTree

from django.conf import settings
from django.contrib import messages
from django.contrib.auth.decorators import login_required
from django.db import transaction
from django.http import FileResponse, Http404, JsonResponse
from django.shortcuts import get_object_or_404, redirect
from django.urls import reverse
from django.utils.text import slugify
from django.views.decorators.http import require_POST, require_safe

from finish import FILES, read_packet

from .importing import chapters, fingerprint, identify, inspect_movie, thumbnail
from .models import Cut, Film, Production

# Only these specific entries can be downloaded independently. The original
# archive remains the immutable input for the local finishing tool.
PARTS = {
    "movie": ("preview.mp4", "Video", "MP4"),
    "deck": ("slides.pptx", "Slides", "PPTX"),
    "brief": ("brief.html", "Printable brief", "HTML"),
    "voice": ("build/narration.wav", "Voiceover", "WAV"),
    "source": ("project.brief.json", "Project", "JSON"),
    "packet": ("production.zip", "Production ZIP for v2", "ZIP"),
}


def validate_packet(archive, preview):
    with zipfile.ZipFile(archive) as z:
        entries = [i for i in z.infolist() if not i.is_dir()]
        if any(i.filename not in (*FILES, "format.txt") for i in entries):
            raise ValueError("Unsupported contents")
        if (
            len(entries) > len(FILES) + 1
            or sum(i.file_size for i in entries) > 540 * 1024**2
        ):
            raise ValueError("Split a large project before saving it")
        if z.getinfo("project.brief.json").file_size > 96 * 1024**2:
            raise ValueError("The project exceeds the revision limit")
        project, timeline = read_packet(archive)
        if (
            not 1 <= len(project["scenes"]) <= 60
            or not 1 <= len(project["title"].strip()) <= 180
        ):
            raise ValueError("Check project title and scene count")
        with z.open("preview.mp4") as src, preview.open("xb") as out:
            shutil.copyfileobj(src, out)
    path, stamp, digest = identify(preview)
    info = inspect_movie(path)
    if not math.isclose(info["seconds"], timeline["total"], abs_tol=0.15):
        raise ValueError("Movie and narration duration differ")
    story = chapters(
        [
            {"title": scene["title"], "text": scene["say"], "start": timing["start"]}
            for scene, timing in zip(project["scenes"], timeline["scenes"], strict=True)
        ],
        info["seconds"],
    )
    poster = thumbnail(path, info["seconds"], None)
    if not poster:
        raise ValueError("No preview")
    source = hashlib.sha256(
        json.dumps(project, sort_keys=True, allow_nan=False).encode()
    ).hexdigest()
    details = dict(
        path=str(path), fingerprint=stamp, poster=poster, chapters=story, **info
    )
    return project["title"], source, digest, details


def store(owner, upload, parent):
    folder = settings.DATA / "productions" / str(owner.pk)
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    archive = folder / (uuid.uuid4().hex + ".zip")
    preview = archive.with_suffix(".mp4")
    keep_archive = keep_preview = False
    try:
        with archive.open("xb") as out:
            for chunk in upload.chunks():
                out.write(chunk)
        title, source, digest, details = validate_packet(archive, preview)
        with transaction.atomic():
            if parent:
                film = Film.objects.get(pk=parent.cut.film_id, owner=owner)
            else:
                film, _ = Film.objects.get_or_create(
                    owner=owner,
                    key="studio-" + source,
                    defaults={
                        "title": title,
                        "collection": "Studio",
                        "date": date.today(),
                    },
                )
            rank = film.cuts.count()
            cut, created = Cut.objects.get_or_create(
                film=film,
                digest=digest,
                defaults={
                    **details,
                    "label": f"Cut {rank + 1}",
                    "rank": rank,
                },
            )
            production, added = Production.objects.get_or_create(
                cut=cut,
                project_hash=source,
                defaults={
                    "path": str(archive),
                    "fingerprint": fingerprint(archive.stat()),
                },
            )
            if created:
                film.date = date.today()
                film.save(update_fields=["date"])
        keep_archive, keep_preview = added, created
        return production
    finally:
        if not keep_archive:
            archive.unlink(missing_ok=True)
        if not keep_preview:
            preview.unlink(missing_ok=True)


def owned(user, pk):
    return get_object_or_404(
        Production.objects.select_related("cut__film"), pk=pk, cut__film__owner=user
    )


@login_required
@require_POST
def save(request):
    importing = request.POST.get("action") == "import"

    def problem(message):
        if importing:
            messages.error(request, message)
            return redirect("add")
        return JsonResponse({"error": message}, status=400)

    parent = request.POST.get("parent")
    if parent:
        try:
            parent = uuid.UUID(parent)
        except ValueError as e:
            raise Http404 from e
        parent = owned(request.user, parent)
    upload = request.FILES.get("packet")
    if not upload or upload.size > 512 * 1024**2:
        return problem("Choose a Production ZIP up to 512 MB.")
    try:
        production = store(request.user, upload, parent)
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        AttributeError,
        EOFError,
        IndexError,
        zipfile.BadZipFile,
        wave.Error,
        ElementTree.ParseError,
        subprocess.SubprocessError,
    ):
        return problem(
            "Couldn’t verify the movie, narration and slides. Choose a complete Brief Studio Production ZIP."
        )
    if importing:
        return redirect("watch", pk=production.cut_id)
    return JsonResponse(
        {
            "watch": reverse("watch", args=[production.cut_id]),
            "source": reverse("assemble", args=[production.pk]),
        },
        status=201,
    )


@login_required
@require_safe
def download(request, pk, part):
    from .views import original

    production = owned(request.user, pk)
    if part not in PARTS:
        raise Http404
    path = PARTS[part][0]
    name = slugify(production.cut.film.title)[:80] or "brief"
    filename = f"{name}-{Path(path).name}"
    if part == "packet":
        data = original(production)
    elif part == "movie":
        data = original(production.cut)
    else:
        data = SpooledTemporaryFile(max_size=2 * 1024**2, dir=settings.DATA)
        try:
            with (
                original(production) as handle,
                zipfile.ZipFile(handle) as z,
                z.open(path) as source,
            ):
                shutil.copyfileobj(source, data)
            data.seek(0)
        except Exception:
            data.close()
            raise
    return FileResponse(
        data,
        as_attachment=True,
        filename=filename,
        content_type="application/octet-stream",
    )


@login_required
@require_safe
def assemble(request, pk):
    from .views import original

    production = owned(request.user, pk)
    with original(production) as f, zipfile.ZipFile(f) as z:
        project = json.loads(z.read("project.brief.json"))
        timeline = json.loads(z.read("build/timeline.json"))
    # Only the draft receives review annotations. Leave the archived source intact.
    for note in production.cut.notes.all():
        i = max(
            i for i, scene in enumerate(timeline["scenes"]) if scene["start"] <= note.at
        )
        notes = project["scenes"][i].setdefault("notes", [])
        at = round(note.at - timeline["scenes"][i]["start"], 3)
        item = {"text": note.text, "at": at, "done": note.done}
        if item not in notes:
            notes.append(item)
    return JsonResponse(project)

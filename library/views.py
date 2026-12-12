import os
import re
from pathlib import Path

from django.contrib.auth.decorators import login_required
from django.http import FileResponse, Http404, HttpResponse, StreamingHttpResponse
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_safe

from . import writer
from .importing import fingerprint
from .models import Attachment, Cut, Film
from .productions import PARTS


@login_required
def home(request):
    films = Film.objects.filter(owner=request.user).prefetch_related("cuts")
    return render(
        request,
        "home.html",
        {
            "films": films,
            "writer_name": writer.name(request.user),
            "cut_count": sum(len(film.cuts.all()) for film in films),
            "collections": sorted(
                {film.collection for film in films if film.collection}
            ),
        },
    )


def owned_cut(request, pk):
    return get_object_or_404(
        Cut.objects.select_related("film"), pk=pk, film__owner=request.user
    )


@login_required
def watch(request, pk):
    cut = owned_cut(request, pk)
    if request.method == "POST":
        action = request.POST.get("action")
        if action == "add":
            try:
                at = float(request.POST.get("at", ""))
            except ValueError:
                return HttpResponse(status=400)
            text = request.POST.get("text", "").strip()
            if not 0 <= at <= cut.seconds or not 1 <= len(text) <= 1500:
                return HttpResponse(status=400)
            note = cut.notes.create(at=round(at, 3), text=text)
        elif action in ("resolve", "reopen"):
            note = get_object_or_404(cut.notes, pk=request.POST.get("note"))
            note.done = action == "resolve"
            note.save(update_fields=["done"])
        else:
            return HttpResponse(status=400)
        return redirect(request.path + "?notes=1")
    versions = list(cut.productions.all())
    return render(
        request,
        "watch.html",
        {
            "cut": cut,
            "film": cut.film,
            "notes": cut.notes.all(),
            "production": versions[0] if versions else None,
            "prior": versions[1:],
            "downloads": PARTS,
        },
    )


def original(item):
    try:
        handle = Path(item.path).open("rb")
    except OSError as e:
        raise Http404 from e
    if fingerprint(os.fstat(handle.fileno())) != item.fingerprint:
        handle.close()
        raise Http404
    return handle


@login_required
@require_safe
def attachment(request, pk):
    item = get_object_or_404(Attachment, pk=pk, film__owner=request.user)
    return FileResponse(
        original(item),
        as_attachment=True,
        filename=Path(item.path).name,
        content_type="application/octet-stream",
    )


@login_required
@require_safe
def poster(request, pk):
    return HttpResponse(owned_cut(request, pk).poster, content_type="image/jpeg")


def interval(value, size):
    if not value:
        return 0, size - 1
    match = re.fullmatch(r"bytes=(\d{0,20})-(\d{0,20})", value.strip())
    if not match or not any(match.groups()):
        raise ValueError
    a, b = match.groups()
    start = int(a) if a else max(0, size - int(b))
    end = min(size - 1, int(b)) if a and b else size - 1
    if start > end:
        raise ValueError
    return start, end


def chunks(handle, count):
    with handle:
        while count:
            part = handle.read(min(count, 256 * 1024))
            if not part:
                break
            yield part
            count -= len(part)


@login_required
@require_safe
def movie(request, pk):
    item = owned_cut(request, pk)
    handle = original(item)
    size = os.fstat(handle.fileno()).st_size
    value = request.headers.get("Range")
    try:
        start, end = interval(value, size)
    except ValueError:
        handle.close()
        return HttpResponse(status=416, headers={"Content-Range": f"bytes */{size}"})
    handle.seek(start)
    length = end - start + 1
    headers = {"Accept-Ranges": "bytes", "Content-Length": str(length)}
    if value:
        headers["Content-Range"] = f"bytes {start}-{end}/{size}"
    options = dict(
        content_type="video/mp4", status=206 if value else 200, headers=headers
    )
    if request.method == "HEAD":
        handle.close()
        return HttpResponse(**options)
    return StreamingHttpResponse(chunks(handle, length), **options)


@login_required
def summary(request, pk):
    cut = owned_cut(request, pk)
    lines = [cut.film.title, cut.label + "  " + cut.version, ""]
    lines.extend(
        f"{note.stamp}  {'Done' if note.done else 'Open'}  {note.text}"
        for note in cut.notes.all()
    )
    return HttpResponse(
        "\n".join(lines),
        content_type="text/plain; charset=utf-8",
        headers={"Content-Disposition": 'attachment; filename="Review notes.txt"'},
    )


def asset(request, name):
    from django.conf import settings

    if name == "dock.jpg":
        return FileResponse(
            (settings.ROOT / name).open("rb"), content_type="image/jpeg"
        )
    if name not in {
        "style.css",
        "bridge.js",
        "app.js",
        "writer.js",
        "drafts.js",
        "rewrite.js",
        "narration.js",
    }:
        raise Http404
    return FileResponse(
        (settings.ROOT / "library" / "assets" / name).open("rb"),
        content_type="text/css" if name.endswith("css") else "text/javascript",
    )

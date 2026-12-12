"""Use the same bundled editor in a signed-in window, with an explicit save action."""

import json
import secrets

from django.conf import settings
from django.contrib.auth.decorators import login_required
from django.http import Http404, HttpResponse, JsonResponse
from django.middleware.csrf import get_token
from django.shortcuts import get_object_or_404, render
from django.urls import reverse
from django.utils.html import json_script
from django.views.decorators.http import require_safe

from . import narration, writer
from .branding import for_user
from .models import Attachment, Revision
from .productions import owned
from .views import original, owned_cut


@login_required
@require_safe
def editor(request):
    template = (settings.ROOT / "dist" / "Brief Studio.html").read_text(
        encoding="utf-8"
    )
    token = get_token(request)
    style = for_user(request.user)
    if style:
        template = template.replace(
            "<body>", "<body>" + json_script(style, "profileStyle"), 1
        )
    extra = '<script src="/assets/bridge.js"></script>'
    if label := writer.name(request.user):
        extra += (
            json_script(label, "writerName")
            + '<script src="/assets/drafts.js"></script><script src="/assets/rewrite.js"></script><script src="/assets/writer.js"></script>'
        )
    if config := narration.options(request.user):
        extra += (
            json_script([name for name, _ in config["choices"]], "voiceNames")
            + '<script src="/assets/narration.js"></script>'
        )
    nonce = secrets.token_urlsafe(24)
    html = (
        template.replace("connect-src 'none'", "connect-src 'self'", 1)
        .replace("script-src 'unsafe-inline'", "script-src 'unsafe-inline' 'self'", 1)
        .replace(
            '<button id="new">',
            '<button id="libraryHome">Library</button><button id="new">',
            1,
        )
        .replace(
            '<button id="save">Save project</button>',
            f'<button id="save">Download</button><button id="keep" data-token="{token}">Save revision</button>',
            1,
        )
        .replace("<!-- LIBRARY -->", extra, 1)
        .replace("<script>\n", f'<script nonce="{nonce}">\n')
    )
    response = HttpResponse(html)
    response["Content-Security-Policy"] = (
        f"default-src 'none'; script-src 'self' 'nonce-{nonce}'; style-src 'unsafe-inline'; "
        "img-src data: blob:; media-src data: blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
    return response


@login_required
def revisions(request):
    if request.method == "POST":
        if request.content_type != "application/json":
            return HttpResponse(status=400)
        try:
            p = json.loads(request.body)
            if (
                not isinstance(p, dict)
                or p.get("version") != 1
                or not isinstance(p.get("scenes"), list)
                or not 1 <= len(p["scenes"]) <= 60
                or not isinstance(p.get("title"), str)
                or not 1 <= len(p["title"].strip()) <= 250
            ):
                raise ValueError
            json.dumps(p, allow_nan=False)
        except (ValueError, TypeError, RecursionError):
            return HttpResponse(status=400)
        import uuid

        try:
            parent = request.headers.get("X-Parent-Production")
            production = owned(request.user, uuid.UUID(parent)) if parent else None
        except ValueError as exc:
            raise Http404 from exc
        revision = Revision.objects.create(
            production=production,
            owner=request.user,
            title=p["title"],
            scenes=len(p["scenes"]),
            project=p,
        )
        return JsonResponse(
            {"url": reverse("revision", args=[revision.pk])}, status=201
        )
    items = Revision.objects.filter(owner=request.user).defer("project")
    return render(request, "revisions.html", {"items": items})


@login_required
def revision(request, pk):
    saved = get_object_or_404(Revision, pk=pk, owner=request.user)
    response = JsonResponse(saved.project)
    if saved.production_id:
        response["X-Parent-Production"] = str(saved.production_id)
    return response


@login_required
def source(request, pk):
    item = get_object_or_404(
        Attachment, pk=pk, film__owner=request.user, path__endswith=".brief.json"
    )
    with original(item) as f:
        return HttpResponse(f.read(), content_type="application/json")


@login_required
def script(request, pk):
    return JsonResponse(script_project(owned_cut(request, pk)))


def script_project(cut):
    if not cut.chapters or len(cut.chapters) > 60:
        raise Http404
    notes = list(cut.notes.all())
    scenes = []
    for i, chapter in enumerate(cut.chapters):
        start = chapter["start"]
        stop = (
            cut.chapters[i + 1]["start"]
            if i + 1 < len(cut.chapters)
            else cut.seconds + 0.01
        )
        items = [
            {"text": n.text, "done": n.done, "at": round(max(0, n.at - start), 3)}
            for n in notes
            if (not i or n.at >= start) and n.at < stop
        ]
        headline = chapter["title"]
        if headline.startswith("Scene "):
            first = chapter["text"].split("\n")[0]
            if 0 < len(first) <= 72:
                headline = first
        scenes.append(
            {
                "id": "s" + str(i + 1),
                "layout": "cover" if i == 0 else "decision",
                "title": headline if i else cut.film.title,
                "say": chapter["text"],
                "notes": items,
                "source": f"{cut.film.title} / {cut.label} / {chapter['time']}",
            }
        )
    return {"version": 1, "title": cut.film.title, "theme": "Harbor", "scenes": scenes}

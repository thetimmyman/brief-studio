"""Only an operator-installed, fixed adapter can process an owner's draft."""

import json
import subprocess
import sys
from threading import Lock

from django.conf import settings
from django.contrib.auth.decorators import login_required
from django.http import Http404, JsonResponse
from django.views.decorators.http import require_POST

from .writing import check, request_for

busy = Lock()


def name(user):
    folder = settings.DATA / "tools"
    if not user.is_staff or not (folder / "writer.py").is_file():
        return ""
    try:
        return (
            (folder / "writer.txt")
            .read_text(encoding="utf-8")
            .strip()
            .splitlines()[0][:48]
        )
    except (OSError, UnicodeError, IndexError):
        return ""


def run_adapter(packet):
    adapter = settings.DATA / "tools" / "writer.py"
    result = subprocess.run(
        [sys.executable, str(adapter)],
        input=json.dumps(packet).encode(),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        cwd=adapter.parent,
        check=True,
        timeout=270,
    )
    if len(result.stdout) > 128_000:
        raise ValueError
    value = json.loads(result.stdout)
    check(value, packet["schema"])
    return value


@login_required
@require_POST
def write(request, stage):
    if stage not in {"plan", "draft", "review", "revise", "scene", "proof"} or not name(
        request.user
    ):
        raise Http404
    try:
        if request.content_type != "application/json" or len(request.body) > 256_000:
            raise ValueError
        packet = request_for(stage, json.loads(request.body))
    except (ValueError, RecursionError):
        return JsonResponse(
            {
                "error": "Check your slide source and rewrite request."
                if stage == "scene"
                else "Check the audience, decision and up to 80 lines of evidence."
            },
            status=400,
        )
    if not busy.acquire(blocking=False):
        return JsonResponse(
            {"error": "A writing pass is already running. Try again when it finishes."},
            status=409,
        )
    try:
        return JsonResponse(run_adapter(packet))
    except (OSError, subprocess.SubprocessError, ValueError, RecursionError):
        return JsonResponse(
            {
                "error": "The writer did not return a usable result. Check the local tool and try again."
            },
            status=502,
        )
    finally:
        busy.release()

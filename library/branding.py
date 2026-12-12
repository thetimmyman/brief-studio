"""Keep the default style on the signed-in account. Projects embed a copy."""

import base64
import json
import re

from django.contrib import messages
from django.contrib.auth.decorators import login_required
from django.shortcuts import redirect, render

from .models import BrandProfile

LIMIT = 11_000_000


def read_style(content):
    if len(content) > LIMIT:
        raise ValueError("Style too large")
    data = json.loads(content)
    if not isinstance(data, dict) or data.get("version") != 1:
        raise ValueError("Expected style version 1")
    if (
        not isinstance(data.get("name"), str)
        or not 1 <= len(data["name"].strip()) <= 100
    ):
        raise ValueError("Missing style name")
    if not re.fullmatch(r"#[a-f0-9A-F]{6}", str(data.get("accent", ""))):
        raise ValueError("Choose a valid accent color")
    result = {"name": data["name"].strip(), "version": 1, "accent": data["accent"]}
    for key in ("logo", "background"):
        image = data.get(key, "")
        if not isinstance(image, str):
            raise ValueError("Invalid image")
        if image:
            header, raw = image.split(",", 1)
            signature = {
                "data:image/png;base64": b"\x89PNG\r\n\x1a\n",
                "data:image/jpeg;base64": b"\xff\xd8\xff",
            }.get(header)
            if not signature or not base64.b64decode(raw, validate=True).startswith(
                signature
            ):
                raise ValueError("Use embedded JPEG or PNG images")
        result[key] = image
    return result


def for_user(user):
    profile = BrandProfile.objects.filter(owner=user).first()
    return profile.style if profile else None


@login_required
def brand(request):
    if request.method == "POST":
        if request.POST.get("remove") == "1":
            BrandProfile.objects.filter(owner=request.user).delete()
            messages.success(
                request, "Default removed. Saved projects keep their existing style."
            )
        else:
            try:
                file = request.FILES.get("style")
                if not file or file.size > LIMIT:
                    raise ValueError
                style = read_style(file.read())
            except (ValueError, UnicodeError, RecursionError):
                messages.error(
                    request,
                    "Choose a valid Brief Studio style with a name, accent and embedded images.",
                )
            else:
                BrandProfile.objects.update_or_create(
                    owner=request.user, defaults={"style": style}
                )
                messages.success(request, "Brand saved for new briefs in your account.")
        return redirect("brand")
    return render(request, "brand.html", {"style": for_user(request.user)})

"""Members add movies to their own library. Names on disk are generated here."""

import subprocess
import uuid
from datetime import date

from django import forms
from django.conf import settings
from django.contrib import messages
from django.contrib.auth.decorators import login_required
from django.db import transaction
from django.shortcuts import get_object_or_404, redirect, render

from .importing import identify, inspect_movie, thumbnail
from .models import Cut, Film


class UploadForm(forms.Form):
    video = forms.FileField(widget=forms.FileInput(attrs={"accept": "video/mp4,.mp4"}))
    title = forms.CharField(max_length=180)
    collection = forms.CharField(max_length=90, required=False)
    label = forms.CharField(max_length=100, required=False)

    def clean_video(self):
        file = self.cleaned_data["video"]
        if not file.name.lower().endswith(".mp4") or file.size > 512 * 1024**2:
            raise forms.ValidationError("Choose an MP4 up to 512 MB.")
        return file


def ingest(user, film, details):
    folder = settings.DATA / "uploads" / str(user.pk)
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = folder / (uuid.uuid4().hex + ".mp4")
    retained = False
    try:
        with path.open("xb") as f:
            for data in details["video"].chunks():
                f.write(data)
        path, stamp, digest = identify(path)
        prior = Cut.objects.filter(film__owner=user, digest=digest)
        if film:
            prior = prior.filter(film=film)
        if existing := prior.first():
            return existing, False
        info = inspect_movie(path)
        poster = thumbnail(path, info["seconds"], None)
        if not poster:
            raise ValueError("No preview.")
        with transaction.atomic():
            if not film:
                film = Film.objects.create(
                    owner=user,
                    title=details["title"],
                    collection=details["collection"],
                    date=date.today(),
                    key=uuid.uuid4().hex,
                )
            rank = film.cuts.count()
            label = details["label"] or (f"Cut {rank + 1}" if rank else "Main")
            cut = Cut.objects.create(
                film=film,
                path=str(path),
                fingerprint=stamp,
                digest=digest,
                label=label,
                rank=rank,
                poster=poster,
                **info,
            )
        retained = True
        return cut, True
    finally:
        if not retained:
            path.unlink(missing_ok=True)


@login_required
def add(request, pk=None):
    film = get_object_or_404(Film, pk=pk, owner=request.user) if pk else None
    form = UploadForm(request.POST or None, request.FILES or None)
    if film:
        del form.fields["title"], form.fields["collection"]
    if request.method == "POST" and form.is_valid():
        try:
            cut, created = ingest(request.user, film, form.cleaned_data)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError):
            form.add_error(
                "video",
                "Could not read the movie. Use a complete H.264 MP4 and check that FFmpeg is installed.",
            )
        else:
            if not created:
                messages.info(
                    request, "You already have this cut. Opened the existing copy."
                )
            return redirect("watch", cut.pk)
    return render(request, "add.html", {"form": form, "film": film})

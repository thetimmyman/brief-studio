import uuid

from django.conf import settings
from django.db import models


class Film(models.Model):
    id = models.UUIDField(default=uuid.uuid4, primary_key=True, editable=False)
    owner = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE)
    key = models.CharField(max_length=80)
    title = models.CharField(max_length=180)
    collection = models.CharField(max_length=90, blank=True)
    date = models.DateField()

    class Meta:
        ordering = ["-date", "title"]
        constraints = [
            models.UniqueConstraint(fields=["owner", "key"], name="owner_import_key")
        ]


class IndexedFile(models.Model):
    id = models.UUIDField(default=uuid.uuid4, primary_key=True, editable=False)
    label = models.CharField(max_length=100)
    path = models.TextField()
    fingerprint = models.CharField(max_length=160)
    digest = models.CharField(max_length=64)
    rank = models.PositiveSmallIntegerField(default=0)

    class Meta:
        abstract = True
        ordering = ["rank", "label"]


class Cut(IndexedFile):
    film = models.ForeignKey(Film, related_name="cuts", on_delete=models.CASCADE)
    seconds = models.FloatField()
    width = models.PositiveIntegerField()
    height = models.PositiveIntegerField()
    chapters = models.JSONField(default=list)
    version = models.CharField(max_length=50, blank=True)
    poster = models.BinaryField(blank=True, default=bytes)

    @property
    def duration(self):
        m, s = divmod(round(self.seconds), 60)
        return f"{m}:{s:02d}"

    class Meta(IndexedFile.Meta):
        constraints = [
            models.UniqueConstraint(fields=["film", "digest"], name="one_copy_per_film")
        ]


class Attachment(IndexedFile):
    film = models.ForeignKey(Film, related_name="files", on_delete=models.CASCADE)

    class Meta(IndexedFile.Meta):
        constraints = [
            models.UniqueConstraint(
                fields=["film", "digest"], name="one_document_per_film"
            )
        ]

    @property
    def suffix(self):
        from pathlib import Path

        return Path(self.path).suffix[1:].upper()


class Note(models.Model):
    id = models.UUIDField(default=uuid.uuid4, primary_key=True, editable=False)
    cut = models.ForeignKey(Cut, related_name="notes", on_delete=models.CASCADE)
    at = models.FloatField()
    text = models.CharField(max_length=1500)
    done = models.BooleanField(default=False)
    created = models.DateTimeField(auto_now_add=True)

    @property
    def stamp(self):
        return f"{int(self.at) // 60}:{int(self.at) % 60:02d}"

    class Meta:
        ordering = ["at", "created"]


class Revision(models.Model):
    id = models.UUIDField(default=uuid.uuid4, primary_key=True, editable=False)
    owner = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE)
    title = models.CharField(max_length=250)
    project = models.JSONField()
    scenes = models.PositiveSmallIntegerField()
    created = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-created"]

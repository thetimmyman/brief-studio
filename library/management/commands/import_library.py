import json
from pathlib import Path

from django.contrib.auth import get_user_model
from django.core.management.base import BaseCommand, CommandError

from library.importing import index_film


class Command(BaseCommand):
    help = "Index a private JSON list of films. Original videos stay in place."

    def add_arguments(self, parser):
        parser.add_argument("manifest", type=Path)
        parser.add_argument("--user", required=True)

    def handle(self, manifest, user, **kwargs):
        owner = get_user_model().objects.get(username=user, is_active=True)
        records = json.loads(manifest.read_text(encoding="utf-8"))
        for i, record in enumerate(records, 1):
            try:
                index_film(owner, record)
            except Exception as e:
                raise CommandError(f"Check film {i}. {e}") from e
            self.stdout.write(f"Indexed {i} of {len(records)}")

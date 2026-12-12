from pathlib import Path

from django.contrib.auth import get_user_model
from django.core.management.base import BaseCommand, CommandError

from library.branding import read_style
from library.models import BrandProfile


class Command(BaseCommand):
    help = "Preload a local style for one account without changing saved projects."

    def add_arguments(self, parser):
        parser.add_argument("file", type=Path)
        parser.add_argument("--user", required=True)

    def handle(self, file, user, **kwargs):
        owner = get_user_model().objects.get(username=user, is_active=True)
        style = read_style(file.read_bytes())
        profile, created = BrandProfile.objects.get_or_create(
            owner=owner, defaults={"style": style}
        )
        if not created and profile.style != style:
            raise CommandError(
                "A different default is already present. Review it in My brand."
            )
        self.stdout.write("Profile style verified.")

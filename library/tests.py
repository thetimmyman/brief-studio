"""Account and media checks through the local app's HTTP interface."""

import json
import tempfile
from io import StringIO
from pathlib import Path

from django.contrib.auth import get_user_model
from django.core.management import call_command
from django.test import TestCase, override_settings

User = get_user_model()


@override_settings(PASSWORD_HASHERS=["django.contrib.auth.hashers.MD5PasswordHasher"])
class Accounts(TestCase):
    def test_my_brand_is_private_and_reset_does_not_change_an_existing_brief(self):
        from django.core.files.uploadedfile import SimpleUploadedFile

        lead = User.objects.create_user("lead")
        second = User.objects.create_user("second")
        self.client.force_login(lead)
        style = {
            "version": 1,
            "name": "East dock amber",
            "accent": "#ad6000",
            "logo": "",
            "background": "",
        }
        upload = SimpleUploadedFile(
            "amber.brief-style.json",
            json.dumps(style).encode(),
            content_type="application/json",
        )
        self.assertRedirects(self.client.post("/brand/", {"style": upload}), "/brand/")
        self.assertContains(self.client.get("/studio/?new=1"), "East dock amber")
        project = {
            "version": 1,
            "title": "Old brief",
            "style": style,
            "scenes": [{"title": "A"}],
        }
        saved = self.client.post(
            "/revisions/", project, content_type="application/json"
        ).json()["url"]
        self.client.force_login(second)
        self.assertNotContains(self.client.get("/brand/"), "East dock amber")
        self.assertNotContains(self.client.get("/studio/"), "East dock amber")
        self.client.force_login(lead)
        self.client.post("/brand/", {"remove": "1"})
        self.assertNotContains(self.client.get("/studio/"), "East dock amber")
        self.assertEqual(self.client.get(saved).json()["style"], style)

    def test_owner_controls_enrollment_and_disable_takes_effect(self):
        owner = User.objects.create_user("owner", is_staff=True)
        self.assertRedirects(self.client.get("/"), "/login/?next=/")
        self.client.force_login(owner)
        self.assertContains(self.client.get("/accounts/"), "Add account")
        self.client.post("/accounts/", {"username": "guest"})
        guest = User.objects.get(username="guest")
        self.assertFalse(guest.is_staff)
        self.assertFalse(guest.has_usable_password())
        member = self.client_class()
        member.force_login(guest)
        self.assertEqual(member.get("/accounts/").status_code, 403)
        self.assertEqual(member.get("/").status_code, 200)
        self.client.post(f"/accounts/{guest.pk}/toggle/")
        self.assertRedirects(member.get("/"), "/login/?next=/")
        self.assertEqual(
            self.client.post(f"/accounts/{owner.pk}/toggle/").status_code, 404
        )


@override_settings(PASSWORD_HASHERS=["django.contrib.auth.hashers.MD5PasswordHasher"])
class Movies(TestCase):
    def setUp(self):
        self.owner = User.objects.create_user("director")
        self.other = User.objects.create_user("writer", is_staff=True)
        self.client.force_login(self.owner)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        folder = Path(self.temp.name)
        data = override_settings(DATA=folder)
        data.enable()
        self.addCleanup(data.disable)
        self.path = folder / "sample.mp4"
        import subprocess

        subprocess.run(
            [
                "ffmpeg",
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=128x72:d=1",
                "-i",
                "example/opening.mp3",
                "-t",
                "1",
                "-c:a",
                "aac",
                "-threads",
                "1",
                str(self.path),
            ],
            check=True,
        )
        self.doc = folder / "brief.pdf"
        self.doc.write_bytes(b"%PDF-1.5")
        self.manifest = folder / "input.json"
        self.manifest.write_text(
            json.dumps(
                [
                    {
                        "title": "Operations update",
                        "collection": "Weekly",
                        "date": "2026-01-01",
                        "cuts": [
                            {
                                "path": str(self.path),
                                "label": "Main",
                                "chapters": [
                                    {
                                        "start": 0,
                                        "title": "Opening",
                                        "text": "This is the weekly update.",
                                    }
                                ],
                            }
                        ],
                        "files": [{"path": str(self.doc), "label": "Brief"}],
                    }
                ]
            )
        )
        self.load()

    def load(self):
        call_command(
            "import_library", str(self.manifest), user="director", stdout=StringIO()
        )

    def links(self):
        import re

        home = self.client.get("/")
        self.assertContains(home, "Operations update", count=1)
        path = re.search(r'href="(/watch/[^"]+)"', home.content.decode())[1]
        page = self.client.get(path)
        self.assertContains(page, "Opening")
        return [path] + [
            re.search(r'["\x27](/' + key + r'/[^"\x27?]+)', page.content.decode())[1]
            for key in ("movie", "poster", "file")
        ]

    def test_from_import_to_playback_and_separate_accounts(self):
        self.load()
        watch, video, poster, document = self.links()
        response = self.client.get(video, HTTP_RANGE="bytes=3-12")
        self.assertEqual(response.status_code, 206)
        self.assertEqual(
            b"".join(response.streaming_content), self.path.read_bytes()[3:13]
        )
        self.assertIn("no-store", response["Cache-Control"])
        self.assertEqual(
            self.client.get(video, HTTP_RANGE="bytes=800000-").status_code, 416
        )
        head = self.client.head(document)
        self.assertEqual(head.status_code, 200)
        self.assertEqual(int(head["Content-Length"]), len(self.doc.read_bytes()))
        self.assertIsNone(getattr(head, "file_to_stream", None))
        self.assertEqual(self.client.get(document).status_code, 200)
        self.assertEqual(self.client.get(poster).status_code, 200)
        self.client.force_login(self.other)
        self.assertNotContains(self.client.get("/"), "Operations update")
        for url in (watch, video, poster, document):
            self.assertEqual(self.client.get(url).status_code, 404)
        self.client.logout()
        for url in (watch, video, poster, document):
            self.assertEqual(self.client.get(url).status_code, 302)

    def test_timed_notes_return_to_the_correct_cut(self):
        watch, _, _, _ = self.links()
        self.assertRedirects(
            self.client.post(
                watch, {"at": "0.5", "text": "Tighten this", "action": "add"}
            ),
            watch + "?notes=1",
        )
        page = self.client.get(watch + "?notes=1")
        self.assertContains(page, "Tighten this")
        self.assertContains(page, 'data-seek="0.5"')
        self.assertEqual(
            self.client.post(
                watch, {"at": "12.5", "text": "Too late", "action": "add"}
            ).status_code,
            400,
        )
        self.client.force_login(self.other)
        self.assertEqual(
            self.client.post(
                watch, {"at": "0", "text": "hello", "action": "add"}
            ).status_code,
            404,
        )

    def test_uploads_are_account_local(self):
        self.client.force_login(self.other)
        with self.path.open("rb") as f:
            uploaded = self.client.post(
                "/add/", {"video": f, "title": "New footage", "collection": "Trial"}
            )
        self.assertEqual(uploaded.status_code, 302)
        page = self.client.get(uploaded.url)
        self.assertContains(page, "New footage")
        with self.doc.open("rb") as f:
            self.assertContains(
                self.client.post("/add/", {"video": f, "title": "Not a movie"}),
                "Choose an MP4",
            )
        self.client.force_login(self.owner)
        self.assertEqual(self.client.get(uploaded.url).status_code, 404)

    def test_revision_can_start_at_the_script_without_changing_the_video(self):
        watch, _, _, _ = self.links()
        story = watch.replace("watch", "script")
        self.client.post(watch, {"at": 0.4, "text": "Trim opening", "action": "add"})
        project = self.client.get(story).json()
        self.assertEqual(project["scenes"][0]["say"], "This is the weekly update.")
        self.assertEqual(project["scenes"][0]["notes"][0]["at"], 0.4)
        editor = self.client.get("/studio/")
        self.assertContains(editor, "Save revision")
        first = self.client.post(
            "/revisions/", project, content_type="application/json"
        ).json()["url"]
        project["title"] = "Updated close"
        second = self.client.post(
            "/revisions/", project, content_type="application/json"
        ).json()["url"]
        self.assertNotEqual(first, second)
        self.assertEqual(self.client.get(first).json()["title"], "Operations update")
        self.assertContains(self.client.get("/revisions/"), "Updated close")
        self.client.force_login(self.other)
        self.assertNotContains(self.client.get("/revisions/"), "Updated close")
        for route in [first, second, story]:
            self.assertEqual(self.client.get(route).status_code, 404)

    def test_scene_draft_reuses_recorded_audio_and_an_exhibit_by_request(self):
        import base64
        import io
        import wave

        watch, _, _, _ = self.links()
        endpoint = watch.replace("watch", "scenes")
        self.assertEqual(self.client.get(endpoint).status_code, 405)
        self.client.post(
            watch, {"at": 0.4, "action": "add", "text": "Review this shot"}
        )
        draft = self.client.post(endpoint).json()
        scene = draft["scenes"][0]
        self.assertEqual(scene["layout"], "image")
        self.assertTrue(scene["image"].startswith("data:image/jpeg;base64,"))
        self.assertEqual(scene["notes"][0]["text"], "Review this shot")
        self.assertEqual(scene["audio"]["text"], scene["say"])
        with wave.open(
            io.BytesIO(base64.b64decode(scene["audio"]["data"].split(",")[1]))
        ) as sound:
            self.assertAlmostEqual(
                sound.getnframes() / sound.getframerate(), 1.0, places=2
            )
        self.client.force_login(self.other)
        self.assertEqual(self.client.post(endpoint).status_code, 404)
        self.client.force_login(self.owner)
        self.path.write_bytes(b"file replaced")
        self.assertEqual(self.client.post(endpoint).status_code, 404)

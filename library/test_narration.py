"""Use a test voice adapter and disposable cache, without real recordings."""

import json
import sys
import tempfile
from pathlib import Path

from django.contrib.auth import get_user_model
from django.test import TestCase, override_settings


@override_settings(PASSWORD_HASHERS=["django.contrib.auth.hashers.MD5PasswordHasher"])
class NarrationTests(TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.enterContext(override_settings(DATA=self.home))
        self.owner = get_user_model().objects.create_user("producer", is_staff=True)
        self.client.force_login(self.owner)
        self.tools = self.home / "tools"
        self.tools.mkdir()
        self.sentences = ["First beat.\nSecond beat.", "Closing."]
        self.settings = self.tools / "narrator.json"

    def enable(self):
        adapter = self.tools / "fixture.py"
        adapter.write_text("""
import sys,wave
assert sys.stdin.read().strip() in {"First beat.", "Second beat.", "Closing."}
with wave.open(sys.argv[1],"wb") as f:
    f.setparams((1,2,24000,0,"NONE",""))
    f.writeframes(bytes([30,12,60,250])*12000)
""")
        self.settings.write_text(
            json.dumps(
                {
                    "python": sys.executable,
                    "adapter": str(adapter),
                    "model": "fixture",
                    "name": "Sample voice",
                }
            )
        )

    def send(self):
        return self.client.post(
            "/narrate/",
            {"lines": self.sentences, "source": "Never sent"},
            content_type="application/json",
        )

    def test_tool_is_disabled_until_configured_and_owned(self):
        self.assertEqual(self.send().status_code, 404)
        self.enable()
        self.assertContains(self.client.get("/studio/"), "Sample voice")
        self.client.force_login(get_user_model().objects.create_user("other"))
        self.assertNotContains(self.client.get("/studio/"), "Sample voice")
        self.assertEqual(self.send().status_code, 404)
        self.client.logout()
        self.assertEqual(self.send().status_code, 302)

    def test_only_selected_text_yields_matching_audio_and_beats(self):
        self.enable()
        result = self.send().json()["audio"]
        self.assertEqual([a["text"] for a in result], self.sentences)
        self.assertEqual(len(result[0]["cues"]), 2)
        self.assertTrue(result[0]["data"].startswith("data:audio/wav;base64,"))
        self.assertEqual(result, self.send().json()["audio"])
        self.sentences = [""]
        self.assertEqual(self.send().status_code, 400)

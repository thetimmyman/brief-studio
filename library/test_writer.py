"""Exercise the optional writing tool without contacting an inference service."""

import json
import tempfile
from pathlib import Path
from unittest.mock import patch

from django.contrib.auth import get_user_model
from django.test import TestCase, override_settings


@override_settings(PASSWORD_HASHERS=["django.contrib.auth.hashers.MD5PasswordHasher"])
class WriterTests(TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.tools = self.home / "tools"
        self.tools.mkdir()
        self.enterContext(override_settings(DATA=self.home))
        self.owner = get_user_model().objects.create_user("lead", is_staff=True)
        self.brief = {
            "audience": "Operations",
            "decision": "Authorize the trial",
            "facts": "Gate log records a 40 minute wait.\nTarget is 15 minutes.",
            "target": 45,
            "direction": "",
        }
        self.plan = {
            "openings": ["Show the queue", "Start at the gate"],
            "choice": 1,
            "reason": "The delay makes the decision concrete.",
            "arc": ["Wait", "Evidence", "Goal", "Action", "Ask"],
            "cautions": ["The target is untested."],
        }

    def enable(self):
        (self.tools / "writer.txt").write_text("Local writer")
        (self.tools / "writer.py").write_text(
            "import json, sys\n"
            "request = json.load(sys.stdin)\n"
            "assert 'PRIVATE_MARKER' not in json.dumps(request)\n"
            "assert request['stage'] == 'plan'\n"
            "assert request['schema']['type'] == 'object'\n"
            "assert 'Gate log' in request['messages'][1]['content']\n"
            f"print({json.dumps(self.plan)!r})\n"
        )

    def send(self, stage="plan", **extra):
        return self.client.post(
            f"/writer/{stage}/",
            {"brief": self.brief, **extra},
            content_type="application/json",
        )

    def test_optional_tool_is_only_visible_to_configured_owner(self):
        self.client.force_login(self.owner)
        self.assertNotContains(self.client.get("/"), "?write=1")
        self.assertEqual(self.send().status_code, 404)
        self.enable()
        self.assertContains(self.client.get("/"), "Draft with Local writer")
        self.assertContains(self.client.get("/studio/"), "/assets/writer.js")
        self.client.force_login(get_user_model().objects.create_user("member"))
        self.assertNotContains(self.client.get("/"), "?write=1")
        self.assertNotContains(self.client.get("/studio/"), "/assets/writer.js")
        self.assertEqual(self.send().status_code, 404)
        self.client.logout()
        self.assertEqual(self.send().status_code, 302)

    def test_submits_only_chosen_text_then_checks_the_reply(self):
        self.enable()
        self.client.force_login(self.owner)
        self.brief["profile"] = "PRIVATE_MARKER"
        self.assertEqual(self.send(media="PRIVATE_MARKER").json(), self.plan)
        (self.tools / "writer.py").write_text("print('PRIVATE_MARKER')")
        response = self.send()
        self.assertEqual(response.status_code, 502)
        self.assertNotIn(b"PRIVATE_MARKER", response.content)

    def test_bad_input_never_runs_the_writer(self):
        self.enable()
        self.client.force_login(self.owner)
        with patch("subprocess.run") as call:
            self.assertEqual(self.send("revise").status_code, 400)
            self.assertEqual(self.send("unexpected").status_code, 404)
            self.assertEqual(self.client.get("/writer/plan/").status_code, 405)
            self.brief["facts"] = "  "
            self.assertEqual(self.send().status_code, 400)
            call.assert_not_called()

    def test_partial_revision_sends_just_the_selected_text_and_keeps_the_layout(self):
        self.enable()
        self.client.force_login(self.owner)
        scene = {
            "layout": "steps",
            "headline": "Next steps",
            "body": "One\nTwo",
            "spoken": "Try it.\nThen report.",
            "source": "Approved trial",
            "value": "",
            "data": "",
            "logo": "PRIVATE_MARKER",
        }
        response = {
            "headline": "Test the change",
            "lines": ["Try it", "Report"],
            "spoken": ["Try it.", "Then report."],
            "check": "Confirm who reports.",
        }
        (self.tools / "writer.py").write_text(
            "import json,sys\nrequest=json.load(sys.stdin)\n"
            "assert request['stage']=='scene'\n"
            "assert 'PRIVATE_MARKER' not in json.dumps(request)\n"
            "assert 'Approved trial' in request['messages'][-1]['content']\n"
            f"print({json.dumps(response)!r})\n"
        )
        self.assertEqual(
            self.send(
                "scene", scene=scene, direction="Make the heading specific"
            ).json(),
            response,
        )
        self.assertEqual(self.send("scene", scene=scene, direction="").status_code, 400)
        scene["layout"] = "decision"
        self.assertEqual(
            self.send("scene", scene=scene, direction="Shorten").status_code, 200
        )

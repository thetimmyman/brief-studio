import io
import sys
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import finish


class Delivery(unittest.TestCase):
    def test_refuse_review_zip(self):
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as f:
            f.writestr("review.md", "draft")
        with self.assertRaisesRegex(ValueError, "Production ZIP"):
            finish.read_packet(data)

    def test_feedback_and_timings_stay_with_the_scene_after_reorder(self):
        old = {
            "theme": "Pine",
            "brand": "Ops",
            "scenes": [{"id": "a", "title": "A"}, {"id": "b", "title": "B"}],
        }
        new = {
            "theme": "Pine",
            "brand": "Ops",
            "scenes": [{"id": "b", "title": "Updated"}, {"id": "a", "title": "A"}],
        }
        timeline = {"scenes": [{"start": 0, "dur": 5}, {"start": 5, "dur": 4}]}
        changes = finish.changes(old, new, timeline)
        self.assertTrue(any("Updated" in c and c.startswith("0:00") for c in changes))
        self.assertTrue(any("0:05" in c for c in changes))

    def test_mismatched_slide_count_stops_delivery(self):
        path = io.BytesIO()
        with zipfile.ZipFile(path, "w") as deck:
            deck.writestr("ppt/slides/slide1.xml", "<slide/>")
        with self.assertRaisesRegex(ValueError, "slide count"):
            finish.check_deck(path, {"scenes": [{}, {}]})

    def test_master_pins_the_aac_coder_and_bounds_the_encode(self):
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        movie = {
            "codec_type": "video",
            "codec_name": "h264",
            "width": 1920,
            "height": 1080,
            "nb_frames": "90",
        }
        with (
            TemporaryDirectory() as temp,
            patch.object(finish, "probe", return_value=[movie]),
            patch.object(finish, "normalizer", return_value="anull"),
            patch.object(finish, "run", side_effect=RuntimeError("recorded")) as runner,
        ):
            with self.assertRaisesRegex(RuntimeError, "recorded"):
                finish.master(
                    "test.mp4",
                    "voice.wav",
                    {"frames": 90, "total": 3},
                    Path(temp) / "example.mp4",
                )
            args = runner.call_args.args[0]
            self.assertEqual(args[args.index("-aac_coder") + 1], "twoloop")
            self.assertGreater(runner.call_args.kwargs["timeout"], 3)

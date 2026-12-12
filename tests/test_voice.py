import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class Voice(unittest.TestCase):
    def test_narrator_reuses_unchanged_beats_and_keeps_manual_recordings(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / "adapter.py").write_text("""
import sys, wave
from pathlib import Path
with open("calls","a") as f:
    print(sys.stdin.buffer.read().decode(),file=f)
with wave.open(sys.argv[1],"wb") as w:
    w.setparams((1,2,24000,0,"NONE",""))
    w.writeframes(bytes([100,12,190,234])*12000)
""")
            p = json.loads((ROOT / "sample.json").read_text())
            p["scenes"] = p["scenes"][:2]
            p["scenes"][0]["say"] = "One line."
            p["scenes"][1]["say"] = "Keep this.\nEdit this."

            def run():
                (d / "in.json").write_text(json.dumps(p))
                subprocess.run(
                    [
                        sys.executable,
                        str(ROOT / "voice.py"),
                        "in.json",
                        "out.json",
                        "--adapter",
                        "adapter.py",
                        "--model",
                        "fixture",
                    ],
                    cwd=d,
                    check=True,
                )
                return json.loads((d / "out.json").read_text())

            p = run()
            self.assertEqual(len((d / "calls").read_text().splitlines()), 3)
            a = p["scenes"][1]["audio"]
            self.assertEqual(len(a["cues"]), 2)
            self.assertGreater(a["cues"][1], 1)
            p["scenes"][0]["audio"]["provider"] = "Imported"
            p["scenes"][1]["say"] += " Change."
            (d / "out.json").unlink()
            q = run()
            self.assertEqual(len((d / "calls").read_text().splitlines()), 4)
            self.assertEqual(q["scenes"][0], p["scenes"][0])
            self.assertEqual(q["scenes"][1]["audio"]["text"], p["scenes"][1]["say"])

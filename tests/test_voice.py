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


class Currency(unittest.TestCase):
    def test_english_currency_in_the_spoken_copy_only(self):
        from voice import speech_line

        for original, expected in [
            ("About $61,000.", "About 61,000 dollars."),
            ("€1 or £2?", "1 euro or 2 pounds?"),
            (
                "$0.05, $1.01 and $45.50",
                "5 cents, 1 dollar and 1 cent and 45 dollars and 50 cents",
            ),
            ("A £1.10 charge", "A 1 pound and 10 pence charge"),
            ("$1.2 million in June", "1.2 million dollars in June"),
            ("$4k or $3.7M", "4 thousand dollars or 3.7 million dollars"),
            ("€1.20 per unit", "1 euro and 20 cents per unit"),
            ("-$85 at 6.2%", "minus 85 dollars at 6.2%"),
            ("$55.00 plus $1", "55 dollars plus 1 dollar"),
            ("USD 2.7 and CAD 3.00", "USD 2.7 and CAD 3.00"),
            ("$1,5 or €5.420,90", "$1,5 or €5.420,90"),
            ("$7.555 and C$220", "$7.555 and C$220"),
            ("£1.2m. $15.", "1.2 million pounds. 15 dollars."),
            ("$12-$15", "12 dollars to 15 dollars"),
        ]:
            with self.subTest(original):
                self.assertEqual(speech_line(original), expected)

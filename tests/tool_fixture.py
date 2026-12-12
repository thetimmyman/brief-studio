"""Deterministic text and short audio for the disposable authoring test."""

import json
import sys
import wave


def respond(request):
    stage = request["stage"]
    content = request["messages"][-1]["content"]
    assert "Example team" not in content and "data:image" not in content
    data = json.loads(content)
    if stage == "scene":
        assert "data:audio" not in content and "Confirm the start date." not in content
        return {
            "headline": "Test staggered mornings",
            "lines": ["Separate arrival times"],
            "spoken": ["Test appointment slots."],
            "check": "Check the timing.",
        }
    if stage == "plan":
        return {
            "openings": ["Invented 999 minutes", "Start from the request"],
            "choice": 2,
            "reason": "The decision is clear.",
            "arc": ["Request", "Wait", "Evidence", "Pilot", "Decision"],
            "cautions": [],
        }
    assert "999" not in content
    if stage == "proof":
        assert "plan" not in data and "review" not in data
        assert any("Shorten" in msg for msg in data["checks"])
        source = data["draft"]["slides"]

        def edit(i, title):
            slide = source[i - 1]
            return {
                "scene": i,
                "reason": "Check the length.",
                "headline": title,
                "lines": slide["lines"],
                "spoken": slide["spoken"],
                "refs": slide["refs"],
            }

        return {
            "edits": [
                edit(1, "Rethink morning arrivals"),
                edit(4, "Unexpected 707 minutes"),
            ],
            "questions": [],
        }
    if stage == "review":
        assert any("Shorten" in msg for msg in data["checks"])
        assert any("95" in msg for msg in data["checks"])
        return {
            "strongest": "Preserve the comparison.",
            "fixes": [
                {"scene": 1, "problem": "Long headline", "change": "Shorten it."}
            ],
            "verify": ["Confirm the start date."],
        }
    slides = []
    for i, layout in enumerate(["cover", "chart", "metric", "steps", "decision"]):
        headline = [
            "Rethink morning arrivals",
            "Wait by time of day",
            "What would success look like?",
            "Run the trial",
            "Approve the trial",
        ][i]
        slides.append(
            {
                "layout": layout,
                "headline": headline,
                "lines": [
                    ["Stagger appointments"],
                    ["Median wait in minutes", "Compare morning and later arrivals"],
                    ["Target median wait"],
                    ["Offer slots", "Log waits"],
                    ["Approve the pilot"],
                ][i],
                "spoken": [
                    "Use the existing team to test a new schedule for staggered morning appointments.",
                    "Keep track of late departures.",
                ],
                "value": ("95 min" if stage == "draft" else "25 min")
                if layout == "metric"
                else "",
                "chart": [
                    {"label": "Morning", "number": "42"},
                    {"label": "Later", "number": "18"},
                ]
                if layout == "chart"
                else [],
                "refs": [1, 2, 3, 4, 5, 6, 7],
            }
        )
    if stage == "draft":
        slides[0]["headline"] = "A very long headline " * 18
    if stage == "revise":
        slides[0]["headline"] = "The revised draft will still be too long " * 12
        assert "Long headline" in content
    return {"title": "A morning trial", "slides": slides}


if __name__ == "__main__":
    if len(sys.argv) > 1:
        with wave.open(sys.argv[1], "wb") as f:
            f.setparams((1, 2, 24000, 0, "NONE", ""))
            f.writeframes(bytes([30, 12, 60, 250]) * 12000)
    else:
        print(json.dumps(respond(json.load(sys.stdin))))

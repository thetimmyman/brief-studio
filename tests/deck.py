"""Check the saved deck against the editable source with no Office dependency."""

import io
import json
import re
import sys
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET


def plain(text):
    return " ".join(text.split())


def verify(folder):
    p = json.loads((folder / "project.brief.json").read_bytes())
    with zipfile.ZipFile(folder / "slides.pptx") as deck:
        assert deck.testzip() is None
        assert len(
            [k for k in deck.namelist() if re.match(r"ppt/slides/slide\d+.xml$", k)]
        ) == len(p["scenes"])
        for i, s in enumerate(p["scenes"], 1):
            slide = ET.fromstring(deck.read(f"ppt/slides/slide{i}.xml"))
            title = next(
                sp
                for sp in slide.findall(".//{*}sp")
                if sp.find(".//{*}cNvPr").get("name") == "Title"
            )
            assert plain(" ".join(title.itertext())) == plain(s["title"])
            notes = ET.fromstring(deck.read(f"ppt/notesSlides/notesSlide{i}.xml"))
            text = plain(" ".join(notes.itertext()))
            assert plain(s["say"]) in text
            if s["source"]:
                assert plain(s["source"]) in text
                assert "Sources" in text
            assert "Notes" in text and notes.findall(".//{*}buChar")
            print(i, s["id"], "title and notes OK")
        if p["scenes"][3]["id"] == "threshold":
            chart = ET.fromstring(
                deck.read(
                    next(
                        k
                        for k in deck.namelist()
                        if re.fullmatch(r"ppt/charts/chart[0-9]+.xml", k)
                    )
                )
            )
            assert [x.text for x in chart.findall(".//{*}numCache/{*}pt/{*}v")] == [
                "25",
                "42",
            ]
            embedded = next(x for x in deck.namelist() if x.endswith(".xlsx"))
            with zipfile.ZipFile(io.BytesIO(deck.read(embedded))) as data:
                ws = ET.fromstring(data.read("xl/worksheets/sheet1.xml"))
                assert ws.find(".//{*}c[@r='B2']/{*}v").text == "25"
                assert ws.find(".//{*}c[@r='B3']/{*}v").text == "42"
                assert p["scenes"][3]["source"] in "".join(ws.itertext())
                print("Native chart, source and workbook OK")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))

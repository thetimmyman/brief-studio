"""Check a portable ZIP against a separate allowlist and the built editor."""

import sys
import zipfile
from pathlib import Path

expected = {
    "Brief Studio.html",
    "Notices.txt",
    "Start here.txt",
    "Tools/Studio helper.py",
    "Tools/README.md",
    "Tools/voice.py",
    "Tools/windows_voice.py",
    "Tools/finish.py",
    "Tools/render.cjs",
    "Tools/produce.py",
}
with zipfile.ZipFile(sys.argv[1]) as archive:
    assert archive.testzip() is None
    assert sorted(archive.namelist()) == sorted(
        "Brief Studio/" + name for name in expected
    )
    for name in archive.namelist():
        data = archive.read(name)
        if name.endswith(".html"):
            assert data == Path("dist/Brief Studio.html").read_bytes()
            assert b"connect-src 'none'" in data
            assert b"<!-- EXAMPLE -->" not in data
        for private in [
            b"/home/",
            b"/Users/",
            b"127.0.0.1:",
            b"v2 push",
            b"v2 publish",
            b"v2 login",
            b"v2 review",
        ]:
            assert private not in data, name
print("Portable archive matches the expected editor and file list.")

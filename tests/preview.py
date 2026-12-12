"""Start a disposable library and browser test. Ignore any real library settings."""

import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
from pathlib import Path


def exercise():
    with tempfile.TemporaryDirectory() as name:
        home = Path(name).resolve()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = {**os.environ, "BRIEF_STUDIO_HOME": str(home)}
        tools = home / "tools"
        tools.mkdir()
        shutil.copyfile("tests/tool_fixture.py", tools / "writer.py")
        (tools / "writer.txt").write_text("Test writer")
        (tools / "narrator.json").write_text(
            json.dumps(
                {
                    "python": sys.executable,
                    "adapter": str(tools / "writer.py"),
                    "name": "Sample voice",
                    "model": "fixture",
                }
            )
        )
        movie = home / "sample.mp4"
        subprocess.run(
            [
                "ffmpeg",
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x145149:s=320x180:d=3",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
                movie,
            ],
            check=True,
        )
        app = subprocess.Popen(
            [sys.executable, "studio.py", "start", "--no-browser", "--port", str(port)],
            env=env,
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            for line in app.stdout:
                if "Choose your owner password" in line:
                    break
            else:
                raise RuntimeError("Preview did not start.")
            subprocess.run(
                ["node", "tests/library.cjs", home, movie],
                env=env,
                check=True,
                timeout=90,
            )
        finally:
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    exercise()

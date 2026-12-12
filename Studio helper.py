"""Optional local file picker. Requires Python 3.11+ with Tk."""

import os
import subprocess
import sys
from pathlib import Path
from tkinter import Tk, filedialog, messagebox

ROOT = Path(__file__).resolve().parent


def main():
    window = Tk()
    window.withdraw()
    name = filedialog.askopenfilename(
        title="Select a project to narrate or a Production ZIP to finish",
        filetypes=[("Brief Studio", "*.json *.zip")],
    )
    if not name:
        return
    src = Path(name)
    if src.suffix.lower() == ".zip":
        dest = src.with_name(src.stem + " finished")
        command = [sys.executable, ROOT / "finish.py", src, dest]
    elif os.name == "nt":
        dest = src.with_name(src.stem + " voiced.json")
        command = [
            sys.executable,
            ROOT / "voice.py",
            src,
            dest,
            "--adapter",
            ROOT / "windows_voice.py",
            "--model",
            "default",
        ]
    else:
        messagebox.showinfo(
            "Local voices",
            "This shortcut uses the Windows desktop voice. On other systems use voice.py with your local model or import recordings in the editor.",
        )
        return
    if dest.exists():
        messagebox.showwarning(
            "Existing output",
            "Keep your earlier version. Rename the input file before continuing.",
        )
        return
    if not messagebox.askokcancel(
        "Brief Studio", "Create " + str(dest) + " locally? This can take a few minutes."
    ):
        return
    result = subprocess.run(
        command, check=False, capture_output=True, text=True, errors="replace"
    )
    if result.returncode:
        messagebox.showerror("Brief Studio", result.stderr[-1200:])
    else:
        messagebox.showinfo(
            "Ready",
            "Created "
            + str(dest)
            + (
                "\nOpen the voiced project in Brief Studio."
                if src.suffix.lower() == ".json"
                else "\nUse final.mp4 for playback."
            ),
        )


if __name__ == "__main__":
    main()

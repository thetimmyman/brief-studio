"""Offline System.Speech adapter for Windows. Run via voice.py."""

import os
import subprocess
import sys

SCRIPT = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    if ($env:BRIEF_VOICE -ne 'default') { $synth.SelectVoice($env:BRIEF_VOICE) }
    $format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(
        24000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
        [System.Speech.AudioFormat.AudioChannel]::Mono)
    $synth.SetOutputToWaveFile($env:BRIEF_OUTPUT, $format)
    $synth.Speak($env:BRIEF_LINE)
} finally {
    $synth.Dispose()
}
"""

if __name__ == "__main__":
    if os.name != "nt":
        sys.exit("This adapter requires Windows with System.Speech.")
    env = dict(
        os.environ,
        BRIEF_OUTPUT=sys.argv[1],
        BRIEF_VOICE=sys.argv[2],
        BRIEF_LINE=sys.stdin.buffer.read().decode("utf-8"),
    )
    subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", SCRIPT],
        check=True,
        env=env,
        timeout=120,
    )

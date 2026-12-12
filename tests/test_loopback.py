"""Send a synthetic request only to a disposable local model stub."""

import json
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


class LocalModel(unittest.TestCase):
    def test_options_belong_to_operator_and_structured_output_round_trips(self):
        calls = []

        class Stub(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                calls.append(
                    (
                        self.path,
                        json.loads(
                            self.rfile.read(int(self.headers["Content-Length"]))
                        ),
                    )
                )
                self.send_response(200)
                self.end_headers()
                self.wfile.write(
                    json.dumps(
                        {
                            "choices": [
                                {
                                    "finish_reason": "stop",
                                    "message": {"content": json.dumps({"test": "OK"})},
                                }
                            ]
                        }
                    ).encode()
                )

        with (
            HTTPServer(("127.0.0.1", 0), Stub) as server,
            tempfile.TemporaryDirectory() as folder,
        ):
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                Path(folder, "writer.json").write_text(
                    json.dumps({"port": server.server_port, "model": "fixture"})
                )
                script = (
                    Path(__file__).resolve().parents[1]
                    / "examples"
                    / "loopback_writer.py"
                )
                packet = {
                    "stage": "draft",
                    "schema": {"type": "object"},
                    "messages": [{"role": "user", "content": "test"}],
                    "model": "ignored",
                }
                result = subprocess.run(
                    [sys.executable, script],
                    cwd=folder,
                    input=json.dumps(packet).encode(),
                    capture_output=True,
                    timeout=5,
                    check=True,
                )
                self.assertEqual(json.loads(result.stdout), {"test": "OK"})
                self.assertEqual(calls[0][0], "/v1/chat/completions")
                self.assertEqual(calls[0][1]["model"], "fixture")
                self.assertEqual(
                    calls[0][1]["response_format"]["json_schema"]["schema"],
                    packet["schema"],
                )
            finally:
                server.shutdown()
                worker.join(timeout=2)

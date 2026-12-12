"""Optional example for a trusted local chat server with JSON Schema support."""

import json
import sys
from http.client import HTTPConnection
from pathlib import Path


def run(packet):
    config = json.loads(Path("writer.json").read_text(encoding="utf-8"))
    port = config["port"]
    model = config["model"]
    if (
        type(port) is not int
        or not 1024 <= port <= 65535
        or not isinstance(model, str)
        or not model.strip()
    ):
        raise ValueError("Set a port and a model in writer.json")
    stage = packet["stage"]
    body = {
        "model": model,
        "messages": packet["messages"],
        "temperature": {
            "plan": 0.65,
            "draft": 0.45,
            "review": 0.15,
            "revise": 0.25,
            "scene": 0.3,
            "proof": 0.10,
        }[stage],
        "max_tokens": 6800 if stage in ("draft", "revise") else 3500,
        "response_format": {
            "type": "json_schema",
            "json_schema": {"name": "brief_" + stage, "schema": packet["schema"]},
        },
    }
    connection = HTTPConnection("127.0.0.1", port, timeout=230)
    try:
        connection.request(
            "POST",
            "/v1/chat/completions",
            json.dumps(body).encode(),
            {"Content-Type": "application/json"},
        )
        response = connection.getresponse()
        if response.status != 200:
            raise ValueError("The local model declined this request")
        result = json.loads(response.read(500_000))["choices"][0]
        if result.get("finish_reason") != "stop":
            raise ValueError("Incomplete response")
        return json.loads(result["message"]["content"])
    finally:
        connection.close()


if __name__ == "__main__":
    json.dump(run(json.load(sys.stdin)), sys.stdout)

"""Codex speaks newline-delimited JSON-RPC. Kitchen accepts one stateless POST per message."""
import json
import sys
import urllib.request
from pathlib import Path


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def call(connection, message):
    request = urllib.request.Request(
        connection["url"], json.dumps(message).encode(),
        {"Content-Type": "application/json", "Authorization": "Bearer " + connection["token"]},
    )
    with urllib.request.build_opener(NoRedirect).open(request, timeout=120) as response:
        if response.status != 202:
            return json.load(response)


if __name__ == "__main__" and len(sys.argv) == 1:
    path = Path(__file__).with_name("connection.json")
    for line in sys.stdin:
        message = json.loads(line)
        try:
            result = call(json.loads(path.read_text()), message)
        except (OSError, ValueError):
            result = {"jsonrpc": "2.0", "id": message.get("id"), "error": {
                "code": -32000, "message": "Kitchen unavailable. Check sc kitchen mcp status."}}
        if "id" in message:
            print(json.dumps(result), flush=True)

"""Run over SSH as the machine login user. Only stdin carries credentials."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

home = Path.home()
directory = home / ".kitchen-setup" / "kitchen-mcp"
connection = directory / "connection.json"
bridge = directory / "bridge.py"
os.chdir(home)
os.environ["PATH"] = f"{home}/.local/bin:{home}/.local/share/mise/shims:" + os.environ["PATH"]


def codex(*args):
    return subprocess.check_output(["codex", "mcp", *args], stdin=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL, timeout=30)


def write(path, data):
    with tempfile.NamedTemporaryFile(dir=directory, delete=False) as f:
        try:
            f.write(data.encode())
            f.flush()
            os.replace(f.name, path)
        finally:
            Path(f.name).unlink(missing_ok=True)


def check(settings):
    for name in ("whoami", "list_boxes"):
        reply = call(settings, {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                "params": {"name": name, "arguments": {}}})
        if "result" not in reply or reply["result"].get("isError"):
            sys.exit(12)
        if name == "whoami" and reply["result"]["structuredContent"]["login"] != settings["login"]:
            sys.exit(12)


def run():
    data = json.load(sys.stdin)
    action = data["action"]
    if any(line.split()[4] in ("/home", str(home)) for line in Path("/proc/self/mountinfo").read_text().splitlines()):
        sys.exit(13)
    lock = os.open(home, os.O_RDONLY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        sys.exit(16)
    servers = json.loads(codex("list", "--json"))
    entry = next((s for s in servers if s["name"] == "kitchen"), None)
    if entry:
        transport = entry["transport"]
        if transport.get("command") != "python3" or transport.get("args") != [str(bridge)]:
            sys.exit(11)
    if action == "disconnect":
        if connection.exists() and json.loads(connection.read_text())["id"] != data["id"]:
            sys.exit(14)
        connection.unlink(missing_ok=True)
        if entry:
            codex("remove", "kitchen")
        bridge.unlink(missing_ok=True)
        return
    if connection.exists():
        saved = json.loads(connection.read_text())
        if saved["id"] != data["id"]:
            sys.exit(14)
        if not entry or not entry["enabled"] or not bridge.is_file():
            sys.exit(15)
        check(saved)
        return
    if action == "preflight":
        return
    if action == "status":
        sys.exit(15)
    settings = data["connection"]
    check(settings)
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    write(bridge, data["bridge"])
    if not entry:
        codex("add", "kitchen", "--", "python3", str(bridge))
    elif not entry["enabled"]:
        sys.exit(15)
    write(connection, json.dumps(settings))


try:
    run()
except (subprocess.SubprocessError, FileNotFoundError):
    sys.exit(10)
except (OSError, ValueError, KeyError):
    sys.exit(12)

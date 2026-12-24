"""A stand-in `sc` for the Dashboard benchmark (#567). The Kitchen runs it as KITCHEN_SC_BIN
through the wrapper the bench writes, which passes the scratch directory as the first argument.

It answers what the Dashboard and its background readers ask Sandcastle:
  sc ls --json <project>                     20 Machines, 17 running (fleet.py)
  sc stats --project <p> --json              CPU, memory and counters per running Machine
  sc connect -q <path> -- bash -s            the T3 read (actions/t3.sh): pairings, devices, threads
  sc connect -q <path> -- python3 -          the activity read (actions/activity.py), see activity_clock
Anything else answers exit 2, logged as `other`.

The mode is the file <dir>/mode: `fast` answers at once, `slow` sleeps 5 s first and `silent`
120 s, longer than every timeout the Kitchen sets (<dir>/sleeps changes both). Every call is one line of <dir>/sc-calls.log,
written before the sleep: `<epoch ms>\t<mode>\t<kind>\t<arguments>`.
"""

import json
import os
import sys
import time

DIR = sys.argv[1]
ARGS = sys.argv[2:]
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fleet  # noqa: E402

def sleeps():
    """Seconds a call waits in each mode; <dir>/sleeps (`<mode> <seconds>` lines) overrides."""
    out = {"fast": 0, "slow": 5, "silent": 120}
    try:
        with open(os.path.join(DIR, "sleeps")) as f:
            for line in f:
                name, seconds = line.split()
                out[name] = float(seconds)
    except FileNotFoundError:
        pass
    return out


def mode():
    try:
        with open(os.path.join(DIR, "mode")) as f:
            return f.read().strip() or "fast"
    except FileNotFoundError:
        return "fast"


def kind():
    if ARGS[:2] == ["ls", "--json"]:
        return "ls"
    if ARGS[:1] == ["stats"]:
        return "stats"
    if ARGS[:1] == ["connect"] and ARGS[-1:] == ["bash -s"]:
        return "t3"
    if ARGS[:1] == ["connect"] and ARGS[-1:] == ["python3 -"]:
        return "activity"
    return "other"


def machine():
    # sc connect -q <project>/<machine> -- <command>
    path = next((a for a in ARGS[1:] if a.startswith("/")), "")
    return path.rsplit("/", 1)[-1]


def index_of(name):
    for i, box in enumerate(fleet.BOXES):
        if box["machine"] == name:
            return i, box
    return None, None


def listing():
    entries = []
    for i, box in enumerate(fleet.BOXES):
        entries.append({
            "name": box["machine"], "kind": "machine",
            "state": "running" if box["running"] else "stopped",
            "privateIP": f"10.20.0.{10 + i}" if box["running"] else "",
            "publicHostnames": [f"{box['machine']}.bench.example"],
            "defaultPort": 3773,
            "createdAt": "2026-12-20T09:00:00Z",
        })
    return json.dumps({"listings": [{"path": fleet.PROJECT, "level": "project", "entries": entries}]})


def stats():
    now_ns = int(time.time() * 1e9)
    out = []
    for i, box in enumerate(fleet.BOXES):
        if not box["running"]:
            out.append({"name": box["machine"], "state": "stopped"})
            continue
        share = 0.05 + (i % 5) * 0.15  # 5 % to 65 % of one core
        gib = 1 << 30
        out.append({
            "name": box["machine"], "state": "running",
            "cpuUsageNs": int(now_ns * share) % (1 << 62),
            "cpuAllowanceNs": 2_000_000_000,
            "memoryUsageBytes": gib + i * 100_000_000, "memoryPeakBytes": 2 * gib,
            "memoryLimitBytes": 8 * gib, "processes": 40 + i,
            "diskReadBytes": i * 10_000_000, "diskWriteBytes": i * 5_000_000,
            "networkRxBytes": i * 1_000_000, "networkTxBytes": i * 500_000,
        })
    return json.dumps(out)


def t3(index):
    threads = fleet.threads(index)
    devices = [{"sessionId": f"s-{index}-1", "issuedAt": "2026-12-22T08:00:00Z", "connected": index % 2 == 0,
                "lastConnectedAt": "2026-12-23T09:00:00Z",
                "client": {"label": "Unknown device", "deviceType": "desktop", "os": "macOS", "browser": "Chrome"}}]
    return "\n".join([
        "Pairings: []",
        "Devices: " + json.dumps(devices),
        "Threads: " + json.dumps({"threads": threads}),
        'Versions: {"running":"0.0.20","installed":"0.0.20"}',
    ])


def iso(epoch):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch))


# A fixed moment for agents that do nothing: their reads answer the same as the read before.
QUIET_AT = 1_766_900_000


def activity_clock(index):
    """<dir>/activity: absent, every Box's agents work (each read finds more); `idle`, no agent
    works; `working`, only Box 0's (ada's first) works. The bench's stream phase sets it."""
    try:
        with open(os.path.join(DIR, "activity")) as f:
            state = f.read().strip()
    except FileNotFoundError:
        return time.time()
    return time.time() if state == "working" and index == 0 else QUIET_AT


def activity(index):
    now = activity_clock(index)
    grown = int(now - 1_766_000_000)  # grows every second, so each sample adds tokens
    tokens = 1_000_000 * (index + 1) + grown * (50 + index)
    calls = 100 * (index + 1) + grown // 7
    recent = iso(now - 20)
    threads = {}
    for k, thread in enumerate(fleet.threads(index)):
        signals = {"working": thread["status"] == "running", "last_record_at": recent,
                   "model_since": recent, "context_tokens": 40_000 + 9_000 * index,
                   "context_window": 200_000, "model": "claude-opus-5-5", "subagents": 0}
        if index == 1 and k == 0:
            signals["failures"] = {"count": 6, "hash": "0123456789abcdef", "tool": "Bash",
                                   "text": "cargo test --locked -p kitchen", "since": iso(now - 300), "at": recent}
        threads[thread["id"]] = {
            "title": thread["title"], "agent": "claudeAgent", "tool_calls": 30 + k, "tool_errors": k,
            "prompts": 3, "last_at": recent,
            "last_tool": {"at": recent, "name": "Bash", "text": "cargo test --locked", "failed": False},
            "signals": signals,
        }
    return json.dumps({
        "agents": {"claude": {"input": tokens, "output": tokens // 10}, "codex": {"input": 0, "output": 0}},
        "tool_calls": calls, "tool_errors": index % 3, "prompts": 10 + index,
        "models": {"claude": {"claude-opus-5-5": {"input": tokens, "output": tokens // 10, "cached": tokens // 2}}},
        "threads": threads,
        "tools": {"Bash": {"calls": calls, "errors": index % 3}},
        "errors": [],
        "last_prompt": {"at": recent, "text": "Run the tests again and tell me what failed"},
        "last_tool": {"at": recent, "kind": "command_execution", "text": "cargo test --locked", "failed": False},
    })


def main():
    m, k = mode(), kind()
    with open(os.path.join(DIR, "sc-calls.log"), "a") as log:
        log.write(f"{int(time.time() * 1000)}\t{m}\t{k}\t{' '.join(ARGS)}\n")
    if k in ("t3", "activity"):
        sys.stdin.read()
    time.sleep(sleeps().get(m, 0))
    if k == "ls":
        print(listing())
    elif k == "stats":
        print(stats())
    elif k in ("t3", "activity"):
        index, box = index_of(machine())
        if box is None or not box["running"]:
            print(f"sc stand-in: {machine()} is not running", file=sys.stderr)
            return 1
        print(t3(index) if k == "t3" else activity(index))
    else:
        print(f"sc stand-in: unexpected command: {' '.join(ARGS)}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())

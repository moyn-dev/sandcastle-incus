"""A Box's agent activity, printed as one JSON object.

The Kitchen's sampler sends this script on stdin to each running Box every minute
(`sc connect <box> python3 -`). It prints the cumulative tokens of every agent the
Box used (Claude Code, Codex, agy), and from T3 the tool calls, failed tool calls,
prompts, the newest prompt and the newest tool call. It also splits the tokens per
model, and the T3 activity per thread (with the name and text of its newest tool) and per
tool, and lists the latest failed tool calls (never their input). Stdlib only.

Each thread carries `signals`, what the Kitchen decides its health from (docs/session-insights.md,
"Live health"): the running tool, repeated failures, the last progress, context, modes and cost
inputs, from the Claude Code, Codex or agy session it runs on, else from T3's own turn items. A
session no T3 thread runs is a thread of its own, marked `direct`.

Transcripts grow to hundreds of MB, so ~/.cache/kitchen/activity.json remembers how
far each transcript was read and what it summed to; a run reads appended lines only. A session
that was quiet for a day keeps only its sums there, and is read again in full if it goes on.

The counters (tokens, tool calls, errors, prompts) never depend on the signals: each record is
counted first, and whatever the signals run into costs the signals of that record or session.
"""

import hashlib
import json
import os
import re
import sqlite3
import statistics
import sys
import tempfile
import time
from collections import OrderedDict
from datetime import datetime, timezone
from pathlib import Path

HOME = Path.home()
CACHE_PATH = HOME / ".cache" / "kitchen" / "activity.json"
CACHE_VERSION = 5
# The Kitchen redacts a text and only then cuts it to the 300 characters it stores, so it needs the
# text well past them: a secret this cut goes through is one it cannot recognize, and it drops the
# end of a text as long as this (`box_activity::SENT_CHARS`). Long enough for a key or a token with
# the command around it. Almost every command is far shorter; 200 threads with three texts this long
# each print 2.6 MB of ASCII.
TEXT_LIMIT = 4000
# Claude Code writes one record per content block, all with the same message id and
# usage. They are adjacent, so the newest ids of a transcript are enough to dedupe
# across the boundary between two runs.
CLAUDE_TAIL = 64
UNKNOWN_MODEL = "unknown"
MAX_THREADS = 200
MAX_TOOLS = 100
MAX_ERRORS = 20
# agy writes the model of a call as `gemini-api://<model>` in its gen_metadata blob.
AGY_MODEL = re.compile(rb"gemini-api://([A-Za-z0-9._-]+)")

# The Kitchen stops the script after 20 seconds. A first read that takes longer keeps what it read
# and fails, so the next run goes on from there instead of starting over for ever.
READ_SECONDS = 12
# A session is live while it recorded something within a day.
LIVE_SECONDS = 24 * 3600
MAX_DIRECT = 20
MAX_OPEN = 50
MAX_T3_ITEMS = 1000
# A run of identical failures is current while its last failure is among this many calls.
FAILURE_CALLS = 20
MAX_FAILURES = 100
CONTEXTS = 10
# Cost inputs of the last hour, in steps of five minutes.
SPEND_STEP = 300
SPEND_STEPS = 12
# What a call usually takes: the median of its last runs in this Box, once it ran three times.
MAX_HEADS = 200
HEAD_RUNS = 20
MIN_RUNS = 3

# T3 turn item types that are not a tool call. `subagent` is a tool call: it is the
# agent invoking its Agent tool, and the subagent's own work is counted separately
# in the child thread.
NOT_TOOLS = (
    "assistant_message",
    "user_message",
    "reasoning",
    "checkpoint",
    "notification",
    "user_input_request",
    "error",
    "run_interrupt_request",
    "link_request",
)


def cut(text, first_line=False):
    """A text as it was written, which is how the Kitchen knows a secret in it. The Kitchen
    redacts it and puts it on one line."""
    if not isinstance(text, str):
        return None
    if first_line:
        text = next((line for line in text.splitlines() if line.strip()), "")
    return text.strip()[:TEXT_LIMIT] or None


def number(value):
    """A count, 0 for anything that is none."""
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not 0 <= value < 2**53:
        return 0
    return int(value)


def printable(value):
    """`value` with every text valid Unicode: JSON can carry half of a surrogate pair, which the
    Kitchen's reader refuses together with everything around it."""
    if isinstance(value, str):
        return value.encode("utf-16", "surrogatepass").decode("utf-16", "replace")
    if isinstance(value, dict):
        return {printable(key): printable(entry) for key, entry in value.items()}
    if isinstance(value, (list, tuple)):
        return [printable(entry) for entry in value]
    return value


def guarded(work, *args):
    """Runs `work` for the signals: what it raises costs what it was to give, nothing else."""
    try:
        return work(*args)
    except Exception:
        return None


def parsed(text):
    """The JSON of a text, `None` for none, too deep a nesting included."""
    try:
        return json.loads(text)
    except (TypeError, ValueError, RecursionError):
        return None


def parsed_object(text):
    value = parsed(text)
    return value if isinstance(value, dict) else {}


# --- signals: what one session does now ----------------------------------------------

NOW = time.time()
SHELLS = ("Bash", "shell", "exec_command", "local_shell", "command_execution", "run_command", "container.exec")
EDITS = (
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "apply_patch",
    "file_change",
    "write_file",
    "edit_file",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
)
# A question to the person: the agent waits, no tool runs.
QUESTIONS = ("AskUserQuestion", "ExitPlanMode", "request_user_input")
INPUT_FIELDS = (
    "command",
    "cmd",
    "file_path",
    "notebook_path",
    "path",
    "pattern",
    "url",
    "query",
    "CommandLine",
    "Path",
    "AbsolutePath",
    "Url",
    "Query",
    "Pattern",
    "description",
    "prompt",
)

HEREDOC = re.compile(r"<<-?\s*(['\"]?)(\w+)\1([^\n]*)\n.*?(?:\n\s*\2\b|\Z)", re.S)
QUOTED = re.compile(r"'[^']*'|\"(?:\\.|[^\"\\])*\"", re.S)
WRAPPERS = re.compile(
    r"^(?:(?:(?:sudo|time|env|command|exec|nohup|then|do|if|while|until|else|!|timeout\s+(?:-\S+\s+)*\S+|[A-Za-z_]\w*=\S*"
    r"|mise\s+(?:x|exec)\b.*?\s--)\s+)|[({]\s*)+"
)
GIT = r"^git\b(?:\s+-[cC]\s+\S+|\s+--?[\w-]+(?:=\S+)?)*\s+"
COMMIT = re.compile(GIT + r"commit\b(?!.*--dry-run)")
PUSH = re.compile(GIT + r"push\b(?!.*--dry-run)")
TEST = re.compile(
    r"^(?:cargo\s+(?:\+\S+\s+)?(?:nextest|test)|go\s+test|(?:npm|pnpm|yarn|bun|deno)\s+(?:run\s+)?test\S*"
    r"|(?:npx\s+|pnpm\s+|yarn\s+)?(?:vitest|jest|playwright\s+test)|(?:uv\s+run\s+)?pytest|python3?\s+-m\s+(?:pytest|unittest)"
    r"|mise\s+run\s+\S*test\S*|make\s+\S*test\S*|(?:\./)?(?:vendor/bin/)?(?:phpunit|pest)|php\s+artisan\s+test"
    r"|(?:bundle\s+exec\s+)?rspec|(?:\./)?(?:gradlew?|mvnw?)\s+test)(?=\s|$)"
)
SETUP = ("cd", "export", "set", "source", ".", "echo", "mkdir", "pushd", "popd", "true", "sleep", "for", "done", "fi", "")
INTERPRETERS = ("python3", "python", "bash", "sh", "node", "ruby", "php", "perl")
SCRIPT_RUNNERS = ("mise", "npm", "pnpm", "yarn", "bun", "docker", "gh")
# What differs between two runs that fail the same way: durations, times, addresses, thread
# and process numbers, build hashes, and a build tool's progress lines.
NOISE = re.compile(
    r"\b\d+(?:\.\d+)?\s?(?:ms|s|secs?|seconds?|m|mins?|minutes?)\b|\b\d{1,2}:\d{2}(?::\d{2}(?:\.\d+)?)?\b|0x[0-9a-fA-F]+"
    r"|\(\d{3,}\)|\bpid \d+|-[0-9a-f]{16}\b"
)
# The lines codex puts before a command's output, all but the exit code (found in codex 0.174.0).
CODEX_HEADER = re.compile(
    r"^(?:Chunk ID|Wall time|Process running with session ID|Original token count|Total output lines|Duration"
    r"|Warning: truncated output)\b"
)
CODEX_CUT = re.compile(r"\d+ (?:tokens|chars) truncated")
ERROR_LIMIT = 40000
PROGRESS = re.compile(r"^\s*(?:Compiling|Checking|Finished|Running|Blocking|Downloading|Downloaded|Updating|Locking)\b")


def ms(text):
    """An RFC 3339 time as milliseconds since the epoch, `None` for anything else."""
    if not isinstance(text, str):
        return None
    match = re.match(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?(Z|[+-]\d\d:\d\d)$", text)
    if not match:
        return None
    try:
        whole = datetime.fromisoformat(match.group(1) + match.group(3).replace("Z", "+00:00"))
    except ValueError:
        return None
    return int(whole.timestamp()) * 1000 + int(float(match.group(2) or 0) * 1000)


def iso(at):
    if at is None:
        return None
    whole = datetime.fromtimestamp(at // 1000, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S")
    return "%s.%03dZ" % (whole, at % 1000)


def later(*times):
    return max((t for t in times if t is not None), default=None)


def digest(*parts):
    return hashlib.sha256("\0".join(parts).encode("utf-8", "replace")).hexdigest()[:16]


def segments(command):
    """The simple commands of a shell line, without quoted text, here-documents and wrappers."""
    bare = QUOTED.sub('""', HEREDOC.sub(r"\3\n", command))
    return [WRAPPERS.sub("", part.strip()).strip() for part in re.split(r"&&|\|\||[;|&\n]", bare)]


def head(tool, command):
    """What a call is timed as: the tool, or the first words of its command (`cargo test`)."""
    if command is None:
        return tool
    parts = [part for part in segments(command) if part.split(" ", 1)[0] not in SETUP]
    # Text a here-document or a quote left over is no command.
    parts = [part for part in parts if re.match(r"[A-Za-z./~][\w./~+-]+(?=\s|$)", part)]
    chosen = next((part for part in parts if TEST.match(part)), parts[0] if parts else "")
    words = chosen.split()
    if not words:
        return tool
    limit = 3 if words[0] in SCRIPT_RUNNERS else 2
    kept = [words[0].rsplit("/", 1)[-1]]
    for word in words[1:limit]:
        if not re.match(r"[A-Za-z][\w:@-]*$", word):
            break
        kept.append(word)
    if len(kept) == 1 and kept[0] in INTERPRETERS:
        # What a script takes says nothing of another script.
        kept.append(digest(" ".join(command.split())))
    return " ".join(kept)[:80]


def call_input(args):
    """A tool's input in one line, whole."""
    if isinstance(args, str):
        return args
    if not isinstance(args, dict):
        return None
    for field in INPUT_FIELDS:
        value = args.get(field)
        if isinstance(value, str) and value.strip():
            return value
        if isinstance(value, list) and value:
            # Codex runs a line as ["bash", "-lc", line].
            words = [str(part) for part in value]
            return words[2] if len(words) == 3 and words[1] in ("-lc", "-c") else " ".join(words)
    return None


def error_digest(text):
    if len(text) > ERROR_LIMIT:
        text = text[: ERROR_LIMIT // 2] + "\n" + text[-ERROR_LIMIT // 2 :]
    lines = {
        NOISE.sub("#", CODEX_CUT.sub("#", line)).strip()
        for line in text.splitlines()
        if not PROGRESS.match(line) and not CODEX_HEADER.match(line)
    }
    return digest(*sorted(lines - {""}))


def fresh_state():
    return {
        "id": None,
        "parent": None,
        "title": None,
        "prompts": 0,
        "calls": 0,
        "errors": 0,
        "tool": None,
        "open": {},
        "fails": {},
        "first": None,
        "last": None,
        "since": None,
        "host": None,
        "working": False,
        "edit": None,
        "test": None,
        "commit": None,
        "push": None,
        "contexts": [],
        "window": None,
        "model": None,
        "effort": None,
        "permission": None,
        "plan": None,
        "spent": {},
        "spent_since": None,
        "recent": {},
    }


class Durations:
    """How long each call took in this Box: the last runs per head, the heads used last."""

    def __init__(self, runs):
        self.runs = OrderedDict((k, v) for k, v in runs.items() if isinstance(v, list))

    def add(self, name, seconds):
        runs = self.runs.pop(name, [])
        self.runs[name] = (runs + [round(seconds, 1)])[-HEAD_RUNS:]
        while len(self.runs) > MAX_HEADS:
            self.runs.popitem(last=False)

    def usual(self, name):
        runs = self.runs.get(name, [])
        return round(statistics.median(runs), 1) if len(runs) >= MIN_RUNS else None


def record_at(state, at):
    state["last"] = later(state["last"], at)
    if at is not None and (state["first"] is None or at < state["first"]):
        state["first"] = at


def prompted(state, at, text):
    # An agent that was killed left its calls without an end; none of them runs now.
    state["open"] = {}
    state["prompts"] += 1
    state["working"] = True
    state["since"] = at or state["since"]
    if state["title"] is None:
        state["title"] = cut(text, first_line=True)


def called(state, at, call_id, tool, args, turn=None):
    text = call_input(args)
    command = text if tool in SHELLS and text else None
    if command is not None:
        same = " ".join(command.split())
    else:
        same = json.dumps(args, sort_keys=True, default=str)
    does = []
    if tool in EDITS or (command and "apply_patch" in command):
        does.append("edit")
    if command:
        parts = segments(command)
        for what, pattern in (("test", TEST), ("commit", COMMIT), ("push", PUSH)):
            if any(pattern.match(part) for part in parts):
                does.append(what)
    elif tool.endswith(("push_files", "create_or_update_file")):
        does += ["commit", "push"]
    state["calls"] += 1
    state["working"] = True
    state["tool"] = {"at": at, "name": tool[:TEXT_LIMIT], "text": cut(text), "failed": False, "id": call_id}
    state["open"][call_id] = {
        "at": at,
        "tool": tool[:TEXT_LIMIT],
        "text": cut(text),
        "head": head(tool, command),
        "key": digest(tool, same),
        "does": does,
        "turn": turn,
    }
    while len(state["open"]) > MAX_OPEN:
        state["open"].pop(next(iter(state["open"])))


def ended(state, at, call_id, failed, error, durations):
    call = state["open"].pop(call_id, None)
    state["working"] = True
    state["since"] = at or state["since"]
    if call is None:
        return
    if failed:
        state["errors"] += 1
    if state["tool"] and state["tool"]["id"] == call_id:
        state["tool"]["failed"] = failed
        state["tool"]["at"] = at or state["tool"]["at"]
    if at is not None and call["at"] is not None and at >= call["at"] and call["tool"] not in QUESTIONS:
        durations.add(call["head"], (at - call["at"]) / 1000)
    fails = state["fails"]
    seen = fails.pop(call["key"], None)
    if failed:
        of = error_digest(error)
        if not seen or seen["error"] != of:
            seen = {"error": of, "times": []}
        # Each time is kept, since a commit elsewhere in the session ends what came before it.
        seen["times"] = (seen["times"] + [at or state["last"] or 0])[-MAX_FAILURES:]
        seen.update(call=state["calls"], tool=call["tool"], text=call["text"])
        fails[call["key"]] = seen
    for key in [k for k, seen in fails.items() if state["calls"] - seen["call"] >= FAILURE_CALLS]:
        del fails[key]
    for what in call["does"]:
        # A failing test run is still a test run; a failed edit, commit or push changed nothing.
        if what == "test" or not failed:
            state[what] = later(state[what], at)


def failure_run(family, commit):
    """The longest run of failures since the last commit, as (key, run, times)."""
    runs = []
    for one in family:
        for key, seen in one["fails"].items():
            times = [at for at in seen["times"] if commit is None or at > commit]
            if times:
                runs.append((key, seen, times))
    return max(runs, key=lambda run: (len(run[2]), run[2][-1]), default=None)


def turn_over(state):
    state["working"] = False
    state["open"] = {}


def spend(state, at, model, kinds, spending):
    """Adds the [input, cache read, cache write 5m, cache write 1h, output] of a model call."""
    if not any(kinds):
        return
    spending.append((at, model or UNKNOWN_MODEL, kinds))
    if at is not None:
        add_kinds(state["recent"].setdefault(str(at // 1000 // SPEND_STEP), {}), model or UNKNOWN_MODEL, kinds)


def add_kinds(into, model, kinds):
    row = into.setdefault(model, [0, 0, 0, 0, 0])
    for i, n in enumerate(kinds):
        row[i] += n


def signals_of(state, children, durations):
    """The signals of a session with its subagents, whose work, failures and spending are its own."""
    family = [state] + children
    running = min(
        (call for call in state["open"].values() if call["tool"] not in QUESTIONS),
        key=lambda call: call["at"] or 0,
        default=None,
    )
    quiet = (NOW - 600) * 1000
    at_work = [child for child in children if child["working"] and (child["last"] or 0) >= quiet]
    commit = later(*(one["commit"] for one in family))
    # A subagent that ended took its failures with it.
    failure = failure_run([state] + at_work, commit)
    spent, recent = {}, {}
    oldest = int(NOW) // SPEND_STEP - SPEND_STEPS
    for one in family:
        for model, kinds in one["spent"].items():
            add_kinds(spent, model, kinds)
        for step, by_model in one["recent"].items():
            if int(step) > oldest:
                for model, kinds in by_model.items():
                    add_kinds(recent, model, kinds)
    contexts = state["contexts"]
    return {
        "working": state["working"],
        "asking": any(call["tool"] in QUESTIONS for call in state["open"].values()),
        "running": running
        and {
            "at": iso(running["at"]),
            "tool": running["tool"],
            "text": running["text"],
            "usual_seconds": durations.usual(running["head"]),
        },
        "last_record_at": iso(later(*(one["last"] for one in family))),
        "model_since": iso(state["since"]),
        "failures": failure
        and {
            "count": len(failure[2]),
            "hash": digest(failure[0], failure[1]["error"]),
            "tool": failure[1]["tool"],
            "text": failure[1]["text"],
            "since": iso(failure[2][0]),
            "at": iso(failure[2][-1]),
        },
        "edit_at": iso(later(*(one["edit"] for one in family))),
        "test_at": iso(later(*(one["test"] for one in family))),
        "commit_at": iso(commit),
        "push_at": iso(later(*(one["push"] for one in family))),
        "context_tokens": contexts[-1] if contexts else None,
        "context_window": state["window"],
        "context_growth": (contexts[-1] - contexts[0]) // (len(contexts) - 1) if len(contexts) > 1 else None,
        "model": state["model"],
        "effort": state["effort"],
        "permission_mode": state["permission"],
        "plan_mode": state["plan"],
        "subagents": len(at_work),
        "spent": spent,
        "last_hour": recent,
    }


# --- incremental JSONL transcripts -------------------------------------------------


def out_of_time():
    return time.time() - NOW > READ_SECONDS


def read_appended(path, entry, fresh, handle):
    """Feed the complete lines appended since `entry` was saved to `handle`. Returns the entry,
    whether it read a line, and whether it read them all."""
    st = os.stat(path)
    if (
        not isinstance(entry, dict)
        or entry.get("inode") != st.st_ino
        or not isinstance(entry.get("offset"), int)
        or st.st_size < entry["offset"]
        # Only its sums were kept, for the size it had.
        or ("state" not in entry and st.st_size != entry.get("size"))
    ):
        entry = fresh()
        entry["inode"] = st.st_ino
    if "state" not in entry:
        return entry, False, True
    offset, whole = entry["offset"], True
    with open(path, "rb") as f:
        f.seek(offset)
        for line in f:
            if not line.endswith(b"\n"):
                break
            offset += len(line)
            handle(entry, line)
            if out_of_time():
                whole = offset >= st.st_size
                break
    moved = offset != entry["offset"]
    entry["offset"], entry["size"] = offset, st.st_size
    return entry, moved, whole


def add_tokens(models, model, tokens_in, tokens_out, cached):
    """Add to the [input, output, cached] of `model`; input includes cached."""
    row = models.setdefault(model or UNKNOWN_MODEL, [0, 0, 0])
    row[0] += tokens_in
    row[1] += tokens_out
    row[2] += cached


def fresh_claude():
    return {"offset": 0, "models": {}, "tail": [], "state": fresh_state()}


TIMESTAMP = re.compile(rb'"timestamp":\s?"([^"]{20,35})"')
CLAUDE_READ = (b'"usage"', b'"type":"user"', b'"type":"assistant"', b'"type":"custom-title"')


def claude_line(entry, line, durations, spending):
    state = entry["state"]
    if b'"type":"api-request' in line or not any(mark in line for mark in CLAUDE_READ):
        found = TIMESTAMP.findall(line)
        if found:
            record_at(state, ms(found[-1].decode("ascii", "replace")))
        return
    record = parsed(line)
    if not isinstance(record, dict):
        return
    used_tokens = None
    if record.get("type") == "assistant" and isinstance(record.get("message"), dict):
        used_tokens = claude_usage(entry, record["message"])
    guarded(claude_record, state, record, used_tokens, durations, spending)


def claude_record(state, record, used_tokens, durations, spending):
    at = ms(record.get("timestamp"))
    record_at(state, at)
    if isinstance(record.get("entrypoint"), str):
        state["host"] = record["entrypoint"][:TEXT_LIMIT]
    kind, message = record.get("type"), record.get("message")
    if kind == "custom-title":
        state["title"] = cut(record.get("customTitle")) or state["title"]
    elif kind == "user" and isinstance(message, dict):
        claude_user(state, record, message, at, durations)
    elif kind == "assistant" and isinstance(message, dict):
        if used_tokens:
            model, context, repeated, grown = used_tokens
            state["model"] = model or state["model"]
            used(state, context, repeated)
            guarded(spend, state, at, model, grown, spending)
        if isinstance(record.get("effort"), str):
            state["effort"] = record["effort"][:TEXT_LIMIT]
        if record.get("isApiErrorMessage") is True:
            turn_over(state)
            return
        claude_reply(state, message, at)


# What Claude Code writes as the person's: a command of its own and a shell line, with their output.
NO_PROMPT = ("<local-command-", "<command-name>", "<command-message>", "<bash-input>", "<bash-stdout>", "<bash-stderr>")


def claude_user(state, record, message, at, durations):
    mode = record.get("permissionMode")
    if isinstance(mode, str):
        state["permission"], state["plan"] = mode[:TEXT_LIMIT], mode == "plan"
    content = message.get("content")
    blocks = [{"type": "text", "text": content}] if isinstance(content, str) else content
    if not isinstance(blocks, list) or record.get("isMeta") is True or record.get("isCompactSummary") is True:
        return
    for block in blocks:
        if not isinstance(block, dict):
            continue
        if block.get("type") == "tool_result" and isinstance(block.get("tool_use_id"), str):
            error = block.get("content")
            if isinstance(error, list):
                error = "\n".join(str(part.get("text", "")) for part in error if isinstance(part, dict))
            ended(state, at, block["tool_use_id"], block.get("is_error") is True, str(error or ""), durations)
        elif block.get("type") == "text" and isinstance(block.get("text"), str):
            text = block["text"].lstrip()
            if text.startswith("[Request interrupted"):
                turn_over(state)
            elif text.startswith("<task-notification>"):
                # Its background work ended: the agent goes on, and no person asked for it.
                state["working"], state["since"] = True, at or state["since"]
            elif text and not text.startswith(NO_PROMPT):
                prompted(state, at, text)


def claude_reply(state, message, at):
    turn, content = message.get("id"), message.get("content")
    # The API takes a new model call only once every tool call before it has its result.
    state["open"] = {i: call for i, call in state["open"].items() if call["turn"] == turn}
    uses = [b for b in content if isinstance(b, dict) and b.get("type") == "tool_use"] if isinstance(content, list) else []
    for block in uses:
        if isinstance(block.get("id"), str) and isinstance(block.get("name"), str):
            called(state, at, block["id"], block["name"], block.get("input"), turn)
    if message.get("stop_reason") in ("end_turn", "stop_sequence", "max_tokens", "refusal") and not state["open"]:
        turn_over(state)
    elif uses or message.get("stop_reason") != "end_turn":
        state["working"] = True


def claude_usage(entry, message):
    """Counts the tokens of a record's model call. Returns (model, context, whether the call was
    counted before, what grew), `None` for a record without tokens."""
    msg_id, usage = message.get("id"), message.get("usage")
    if not isinstance(msg_id, str) or not isinstance(usage, dict):
        return None
    written, split = number(usage.get("cache_creation_input_tokens")), usage.get("cache_creation")
    hour = min(written, number(split.get("ephemeral_1h_input_tokens"))) if isinstance(split, dict) else 0
    now = [
        number(usage.get("input_tokens")),
        number(usage.get("cache_read_input_tokens")),
        written - hour,
        hour,
        number(usage.get("output_tokens")),
    ]
    tail = OrderedDict((row[0], row[1:]) for row in entry["tail"])
    repeated = msg_id in tail
    seen = tail.pop(msg_id, [0, 0, 0, 0, 0])
    # A repeated id adds only what grew, should a later block carry a larger usage.
    grown = [max(0, a - b) for a, b in zip(now, seen)]
    model = message.get("model") if isinstance(message.get("model"), str) else None
    add_tokens(entry["models"], model, sum(grown[:4]), grown[4], grown[1])
    tail[msg_id] = [max(a, b) for a, b in zip(now, seen)]
    while len(tail) > CLAUDE_TAIL:
        tail.popitem(last=False)
    entry["tail"] = [[i] + row for i, row in tail.items()]
    # Claude Code's own `<synthetic>` records carry a usage of nothing.
    return (model, sum(tail[msg_id][:4]), repeated, grown) if any(now) else None


def used(state, context, repeated=False):
    if repeated and state["contexts"]:
        state["contexts"].pop()
    state["contexts"] = (state["contexts"] + [context])[-CONTEXTS:]


def fresh_codex():
    return {"offset": 0, "models": {}, "model": None, "id": None, "copying": False, "total": [0, 0, 0], "state": fresh_state()}


CODEX_EXIT = re.compile(r"^(?:Exit code:|Process exited with code)\s*(-?\d+)", re.M)


CODEX_RUNS_ON = re.compile(r"^Process running with session ID (\d+)", re.M)


def codex_failed(output):
    """Whether a tool's output says it failed, and its text."""
    value = parsed(output) if isinstance(output, str) else output
    if not isinstance(value, dict):
        text = output if isinstance(output, str) else json.dumps(output)
        found = CODEX_EXIT.search(text)
        return bool(found and int(found.group(1))), text
    text = value.get("output") if isinstance(value.get("output"), str) else json.dumps(value, sort_keys=True)
    metadata = value.get("metadata")
    if isinstance(metadata, dict) and isinstance(metadata.get("exit_code"), int):
        return metadata["exit_code"] != 0, text
    found = CODEX_EXIT.search(text)
    return value.get("success") is False or bool(found and int(found.group(1))), text


def codex_line(entry, line, durations, spending):
    record = parsed(line)
    if not isinstance(record, dict):
        return
    payload = record.get("payload")
    grown = None
    if isinstance(payload, dict):
        if codex_copied(entry, record.get("type"), payload):
            if payload.get("type") == "token_count":
                codex_total(entry, payload.get("info"))
            guarded(record_at, entry["state"], ms(record.get("timestamp")))
            return
        if record.get("type") == "turn_context" and isinstance(payload.get("model"), str):
            entry["model"] = payload["model"]
        elif record.get("type") == "event_msg" and payload.get("type") == "token_count":
            grown = codex_tokens(entry, payload.get("info"))
    guarded(codex_record, entry["state"], record, entry["model"], grown, durations, spending)


def codex_copied(entry, kind, payload):
    """Whether the record is the original's, which a fork copied: it is counted there. A fork's own
    session_meta comes first, then perhaps the original's and its history, whose turns keep their
    ids. The ids are UUIDv7, so an own turn is one that is not older than the fork
    (found in codex 0.120.0 and 0.174.0)."""
    if kind == "session_meta" and isinstance(payload.get("id"), str):
        if entry["id"] is None:
            entry["id"] = payload["id"]
            if isinstance(payload.get("forked_from_id"), str):
                # Its running total begins with the original's, which is not known yet.
                entry["copying"], entry["total"] = True, None
            return False
        entry["copying"] = entry["copying"] or payload["id"] != entry["id"]
        return entry["copying"]
    if not entry["copying"]:
        return False
    what = payload.get("type")
    if what == "thread_settings_applied" and payload.get("thread_id") == entry["id"]:
        return False
    if kind == "turn_context" or (kind == "event_msg" and what in ("task_started", "turn_started")):
        turn = payload.get("turn_id")
        # Without an id that can be compared nothing tells them apart, and own work must not be lost.
        entry["copying"] = isinstance(turn, str) and len(turn) == len(entry["id"]) == 36 and turn < entry["id"]
    return entry["copying"]


def codex_total(entry, info):
    """Moves the session's running total on. Returns what it was and what it is, `None` when the
    record has none."""
    total = info.get("total_token_usage") if isinstance(info, dict) else None
    if not isinstance(total, dict):
        return None
    was, now = entry["total"], codex_counts(total)
    entry["total"] = now
    return was, now


def codex_counts(usage):
    return [number(usage.get(k)) for k in ("input_tokens", "output_tokens", "cached_input_tokens")]


def codex_tokens(entry, info):
    """Counts the growth of the session's running total, for the model of the newest
    turn_context. Returns whether it grew."""
    moved = codex_total(entry, info)
    if moved is None:
        return False
    was, now = moved
    if was is None:
        # The first count of a fork without a copy: the last call is all that is its own.
        last = info.get("last_token_usage")
        grown = codex_counts(last if isinstance(last, dict) else {})
    else:
        grown = [max(0, a - b) for a, b in zip(now, was)]
    add_tokens(entry["models"], entry["model"], *grown)
    return any(grown)


def codex_record(state, record, model, grown, durations, spending):
    at, payload = ms(record.get("timestamp")), record.get("payload")
    record_at(state, at)
    if not isinstance(payload, dict):
        return
    kind, what = record.get("type"), payload.get("type")
    if kind == "session_meta":
        codex_session(state, payload)
    elif kind == "turn_context":
        codex_context(state, payload)
    elif kind == "event_msg":
        if what == "token_count":
            codex_spent(state, at, model, payload.get("info"), grown, spending)
        elif what == "user_message" and isinstance(payload.get("message"), str):
            codex_prompted(state, at, what, payload["message"])
        elif what == "item_completed" and isinstance(payload.get("item"), dict):
            codex_item(state, at, payload["item"], durations)
        elif what == "thread_settings_applied":
            settings = payload.get("thread_settings")
            work = settings.get("collaboration_mode") if isinstance(settings, dict) else None
            effort = work["settings"].get("reasoning_effort") if isinstance(work, dict) and isinstance(work.get("settings"), dict) else None
            if isinstance(effort, str):
                state["effort"] = effort[:TEXT_LIMIT]
        elif what in ("task_started", "turn_started"):
            state.update(open={}, working=True, since=at or state["since"])
            if isinstance(payload.get("collaboration_mode_kind"), str):
                state["plan"] = payload["collaboration_mode_kind"] == "plan"
            state["window"] = number(payload.get("model_context_window")) or state["window"]
        elif what in ("task_complete", "turn_complete", "turn_aborted"):
            turn_over(state)
    elif kind == "response_item" and isinstance(payload.get("call_id"), str):
        codex_call(state, at, what, payload["call_id"], payload, durations)


def codex_call(state, at, what, call_id, payload, durations):
    if what == "local_shell_call":
        called(state, at, call_id, "local_shell", payload.get("action"))
        if payload.get("status") in ("completed", "failed"):
            ended(state, at, call_id, payload["status"] == "failed", "", durations)
    elif what in ("function_call", "custom_tool_call"):
        name, args = str(payload.get("name") or what), payload.get("arguments", payload.get("input"))
        value = parsed(args) if isinstance(args, str) else args
        value = value if isinstance(value, dict) else {}
        if name == "write_stdin":
            # It waits on a command that runs already: that one is the call.
            state["calls"] += 1
            state["waits"] = {"id": call_id, "on": str(value.get("session_id"))}
            return
        called(state, at, call_id, name, value or args)
    elif what in ("function_call_output", "custom_tool_call_output"):
        failed, error = codex_failed(payload.get("output"))
        # What the command printed comes after the header and can say anything.
        runs_on = CODEX_RUNS_ON.search(error[:ERROR_LIMIT].split("\nOutput:", 1)[0])
        waits = state.get("waits")
        if waits and waits["id"] == call_id:
            # A codex that writes no CommandExecution item ends the command here.
            call_id = next((i for i, call in state["open"].items() if call.get("session") == waits["on"]), None)
            if call_id is None or runs_on or not CODEX_EXIT.search(error):
                state["since"] = at or state["since"]
                return
        elif runs_on and call_id in state["open"]:
            state["open"][call_id]["session"] = runs_on.group(1)
            return
        ended(state, at, call_id, failed, error, durations)


def codex_item(state, at, item, durations):
    kind = item.get("type")
    if kind == "UserMessage":
        said = [part["text"] for part in item.get("content") or [] if isinstance(part, dict) and isinstance(part.get("text"), str)]
        codex_prompted(state, at, kind, "\n".join(said))
    elif kind == "CommandExecution" and item.get("id") in state["open"] and isinstance(item.get("exit_code"), int):
        output = item.get("aggregated_output")
        ended(state, at, item["id"], item["exit_code"] != 0, output if isinstance(output, str) else "", durations)


def codex_prompted(state, at, told_by, text):
    # A codex may write a prompt in more than one kind of record: the first kind counts.
    state["told_by"] = state.get("told_by") or told_by
    if state["told_by"] == told_by:
        prompted(state, at, text)


def codex_session(state, payload):
    if state["id"] or not isinstance(payload.get("id"), str):
        return
    state["id"] = payload["id"]
    if isinstance(payload.get("originator"), str):
        state["host"] = payload["originator"][:TEXT_LIMIT]
    source = payload.get("source")
    agent = source.get("subagent") if isinstance(source, dict) else None
    spawn = agent.get("thread_spawn") if isinstance(agent, dict) else None
    if isinstance(spawn, dict) and isinstance(spawn.get("parent_thread_id"), str):
        state["parent"] = spawn["parent_thread_id"]


def codex_context(state, payload):
    if isinstance(payload.get("model"), str):
        state["model"] = payload["model"][:TEXT_LIMIT]
    if isinstance(payload.get("effort"), str):
        state["effort"] = payload["effort"][:TEXT_LIMIT]
    sandbox = payload.get("sandbox_policy")
    mode = sandbox.get("type", sandbox.get("mode")) if isinstance(sandbox, dict) else sandbox
    if isinstance(mode, str):
        state["permission"] = mode[:TEXT_LIMIT]
    work = payload.get("collaboration_mode")
    work = work.get("mode") if isinstance(work, dict) else work
    if isinstance(work, str):
        state["plan"] = work == "plan"


def codex_spent(state, at, model, info, grown, spending):
    if not isinstance(info, dict):
        return
    state["window"] = number(info.get("model_context_window")) or state["window"]
    # The last call's own tokens, by kind, which the running total does not tell.
    last = info.get("last_token_usage")
    if not grown or not isinstance(last, dict):
        return
    tokens_in, cached = number(last.get("input_tokens")), number(last.get("cached_input_tokens"))
    used(state, tokens_in)
    spend(state, at, model, [max(0, tokens_in - cached), cached, 0, 0, number(last.get("output_tokens"))], spending)


def merge_models(into, models):
    for model, (a, b, c) in models.items():
        add_tokens(into, model, a, b, c)


UNREAD = []


def transcripts(pattern_root, glob, old, fresh, handle, durations):
    """Sum the transcripts under `pattern_root`; return (sessions, models, cache, live states)."""
    new, sessions, models, live = {}, 0, {}, []
    if not pattern_root.is_dir():
        return 0, models, new, live
    progress = False
    for path in sorted(pattern_root.glob(glob)):
        key, spending = str(path), []
        if progress and out_of_time():
            # Kept as it was: the next run reads on. Each run reads some of one file at least.
            UNREAD.append(key)
            if key in old:
                new[key] = old[key]
            continue
        try:
            entry, moved, whole = read_appended(path, old.get(key), fresh, lambda e, line: handle(e, line, durations, spending))
        except OSError:
            continue
        except Exception:
            # Its entry is of no use: the next run begins the file anew, and the others count now.
            continue
        progress = progress or moved
        new[key] = entry
        sessions += 1
        merge_models(models, entry["models"])
        state = entry.get("state")
        if not whole:
            UNREAD.append(key)
        if state is None or not whole:
            continue
        if (state["last"] or 0) < (NOW - LIVE_SECONDS) * 1000:
            for name in [name for name in entry if name not in ("inode", "offset", "size", "models")]:
                del entry[name]
            continue
        oldest = int(NOW) // SPEND_STEP - SPEND_STEPS
        state["recent"] = {step: by for step, by in state["recent"].items() if int(step) > oldest}
        live.append((path, state, spending))
    return sessions, models, new, live


def families(live):
    """The live sessions by id, each with its subagents; what each spent since the last commit
    of any of them is brought up to date with this run's `spending`."""
    by_id = {state["id"]: (state, []) for _, state, _ in live if not state["parent"]}
    members = {}
    for _, state, spending in live:
        root = state["parent"] or state["id"]
        members.setdefault(root, []).append((state, spending))
        if state["parent"] and root in by_id:
            by_id[root][1].append(state)
    for family in members.values():
        commit = later(*(state["commit"] for state, _ in family))
        for state, spending in family:
            if state["spent_since"] != commit:
                state["spent"], state["spent_since"] = {}, commit
            for at, model, kinds in spending:
                if commit is None or (at is not None and at > commit):
                    add_kinds(state["spent"], model, kinds)
    return by_id


def claude(old, durations):
    root = HOME / ".claude" / "projects"
    found = transcripts(root, "**/*.jsonl", old, fresh_claude, claude_line, durations)
    for path, state, _ in found[3]:
        # A subagent's file is <session>/subagents/**/agent-<id>.jsonl.
        parts = path.parts
        state["id"] = path.stem
        if "subagents" in parts:
            state["parent"] = parts[parts.index("subagents") - 1]
    return found[:3] + (guarded(families, found[3]) or {},)


def codex(old, durations):
    root = HOME / ".codex" / "sessions"
    found = transcripts(root, "**/rollout-*.jsonl", old, fresh_codex, codex_line, durations)
    for path, state, _ in found[3]:
        state["id"] = state["id"] or path.stem
    return found[:3] + (guarded(families, found[3]) or {},)


# --- agy: protobuf in SQLite --------------------------------------------------------


def varint(buf, i):
    result = shift = 0
    while True:
        byte = buf[i]
        i += 1
        result |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return result, i


def pb_fields(buf):
    """Yield (field, wire type, value) of one protobuf message."""
    i, end = 0, len(buf)
    while i < end:
        key, i = varint(buf, i)
        field, wire = key >> 3, key & 7
        if wire == 0:
            value, i = varint(buf, i)
        elif wire == 1:
            value, i = buf[i : i + 8], i + 8
        elif wire == 2:
            length, i = varint(buf, i)
            value, i = buf[i : i + length], i + length
        elif wire == 5:
            value, i = buf[i : i + 4], i + 4
        else:
            raise ValueError("unsupported wire type %d" % wire)
        if i > end:
            raise ValueError("truncated protobuf")
        yield field, wire, value


def pb_message(buf, field):
    for f, wire, value in pb_fields(buf):
        if f == field and wire == 2:
            return value
    return None


def agy_usage(blob):
    """Tokens of one model call: gen_metadata.data, field 1, then field 4.

    In that message 2 is uncached input, 3 output, 5 cache read, 9 thinking.
    Input here is 2 + 5, all input with cached included, like the other agents.
    Returns (input, output, cached).
    """
    usage = pb_message(blob, 1)
    usage = pb_message(usage, 4) if usage is not None else None
    if usage is None:
        return 0, 0, 0
    counts = {f: v for f, wire, v in pb_fields(usage) if wire == 0}
    return number(counts.get(2)) + number(counts.get(5)), number(counts.get(3)), number(counts.get(5))


def agy_db(path, live):
    conn = sqlite3.connect("file:%s?mode=ro" % path, uri=True)
    try:
        # agy names the model only in a conversation's first call, so a call without one
        # is the model named before it.
        models, model = {}, None
        for (blob,) in conn.execute("SELECT data FROM gen_metadata ORDER BY rowid"):
            if isinstance(blob, bytes):
                try:
                    usage = agy_usage(blob)
                except (ValueError, IndexError):
                    continue
                found = AGY_MODEL.search(blob)
                model = found.group(1).decode() if found else model
                add_tokens(models, model, *usage)
        state = None
        if live:
            state = guarded(agy_state, conn, path.stem)
        return models, state
    finally:
        conn.close()


AGY_FAILED = 7
AGY_ENDED = (3, AGY_FAILED)
AGY_EXIT = re.compile(r"Command exited with code (-?\d+)")


def pb_text(buf, field):
    value = pb_message(buf, field) if buf is not None else None
    return value.decode("utf-8", "replace") if value is not None else None


def pb_number(buf, field):
    return next((v for f, wire, v in pb_fields(buf) if f == field and wire == 0), None) if buf is not None else None


def agy_state(conn, session):
    """What agy's `steps` say of a conversation: the fields `agent_sessions/agy.rs` reads. agy
    records no effort, permission, plan mode or context window. A result's step carries the time
    its tool began, so agy's calls add nothing to what a call usually takes."""
    state, spending = fresh_state(), []
    state["id"] = session
    for status, payload, error in conn.execute("SELECT status, step_payload, error_details FROM steps ORDER BY idx"):
        try:
            agy_step(state, status, payload or b"", error or b"", spending)
        except Exception:
            continue
    for at, model, kinds in spending:
        if state["commit"] is None or (at is not None and at > state["commit"]):
            add_kinds(state["spent"], model, kinds)
    return state


def agy_step(state, status, payload, error, spending):
    meta = pb_message(payload, 5)
    made = pb_message(meta, 1) if meta is not None else None
    seconds = pb_number(made, 1)
    at = seconds * 1000 + (pb_number(made, 2) or 0) // 1000000 if seconds is not None else None
    record_at(state, at)
    settings = pb_message(meta, 24) if meta is not None else None
    model = (pb_text(settings, 8) or "").replace("gemini-api://", "")[:TEXT_LIMIT]
    state["model"] = model or state["model"]
    usage = pb_message(meta, 9) if meta is not None else None
    if usage is not None:
        counts = {f: v for f, wire, v in pb_fields(usage) if wire == 0}
        fresh_in, cached = number(counts.get(2)), number(counts.get(5))
        used(state, fresh_in + cached)
        spend(state, at, state["model"], [fresh_in, cached, 0, 0, number(counts.get(3))], spending)
    said, reply = pb_message(payload, 19), pb_message(payload, 20)
    answers = pb_message(meta, 4) if meta is not None else None
    if said is not None:
        state["open"] = {}
        prompted(state, at, pb_text(said, 2) or "")
    elif reply is not None:
        state["open"] = {}
        calls = [value for f, wire, value in pb_fields(reply) if f == 7 and wire == 2]
        for call in calls:
            called(state, at, pb_text(call, 1) or "", pb_text(call, 2) or "", parsed(pb_text(call, 3) or ""))
        if not calls:
            turn_over(state)
    elif answers is not None:
        call_id = pb_text(answers, 1) or ""
        if status not in AGY_ENDED:
            if call_id in state["open"]:
                state["open"][call_id]["at"] = at
            return
        text = ""
        for f, wire, value in pb_fields(payload):
            if f >= 100 and f != 114 and wire == 2:
                text = text or pb_text(pb_message(value, 2), 1) or ""
        failure = pb_text(error, 3) or pb_text(error, 2) or ""
        exited = AGY_EXIT.match(text)
        failed = status == AGY_FAILED or bool(failure) or bool(exited and int(exited.group(1)))
        ended(state, at, call_id, failed, text or failure, Durations({}))


def file_sig(path):
    sig = []
    for p in (path, Path(str(path) + "-wal")):
        try:
            st = os.stat(p)
            sig += [st.st_mtime_ns, st.st_size]
        except OSError:
            sig += [0, 0]
    return sig


def agy(old, durations):
    root = HOME / ".gemini" / "antigravity-cli" / "conversations"
    new, sessions, models, live = {}, 0, {}, {}
    if not root.is_dir():
        return 0, models, new, live
    for path in sorted(root.glob("*.db")):
        key, sig = str(path), file_sig(path)
        entry = old.get(key)
        recent = max(sig[0], sig[2]) / 1e9 > NOW - LIVE_SECONDS
        if not isinstance(entry, dict) or entry.get("sig") != sig or not isinstance(entry.get("models"), dict):
            try:
                by_model, state = agy_db(path, recent)
            except sqlite3.Error:
                continue
            entry = {"sig": sig, "models": by_model, "state": state}
        if not recent:
            entry.pop("state", None)
        new[key] = entry
        sessions += 1
        merge_models(models, entry["models"])
        state = entry.get("state")
        if state and (state["last"] or 0) >= (NOW - LIVE_SECONDS) * 1000:
            live[state["id"]] = (state, [])
    return sessions, models, new, live


# --- T3: tool calls, errors, prompts ------------------------------------------------


def tool_text(kind, payload):
    if kind == "command_execution":
        return cut(payload.get("input"))
    if kind == "file_change":
        return cut(payload.get("fileName"))
    if kind == "subagent":
        return cut(payload.get("prompt"), first_line=True)
    if kind == "dynamic_tool":
        name = payload.get("toolName") or ""
        args = payload.get("input")
        if isinstance(args, dict):
            for k in ("file_path", "command", "pattern", "url", "query", "path"):
                if isinstance(args.get(k), str):
                    return cut("%s %s" % (name, args[k]))
        return cut(name)
    for k in ("input", "fileName", "toolName", "query", "title", "prompt"):
        text = cut(payload.get(k))
        if text:
            return text
    return None


def item_text(kind, payload_json):
    """What a turn item did, in one line, as the Box-level last tool shows it."""
    payload = parsed(payload_json)
    return tool_text(kind, payload) if isinstance(payload, dict) else None


NATIVE_ID = re.compile(r'"nativeId"\s*:\s*"([^"\\]+)"')
# T3 names itself to Claude Code (CLAUDE_CODE_ENTRYPOINT is t3-code) and to codex (its client).
T3_HOST = "t3"
# It records a session a moment after the agent began it.
T3_RECORDS_WITHIN = 120


class T3Sessions:
    """What T3 records of its threads beside their turn items: which native session each runs
    on, its modes, its context and its running subagents. A column an older T3 lacks is nothing
    recorded, and a row that cannot be read costs that row. Raises when the sessions themselves
    cannot be read, for then nothing tells T3's sessions from those run without it."""

    def __init__(self, conn):
        self.conn = conn
        self.threads, self.native, self.known = {}, {}, set()
        self.context, self.windows, self.subagents, self.running = {}, {}, {}, set()
        for thread, runtime, interaction, active, payload in self.rows(
            "SELECT thread_id, runtime_mode, interaction_mode, active_provider_thread_id, payload_json "
            "FROM orchestration_v2_projection_threads"
        ):
            selection = parsed_object(payload).get("modelSelection")
            words = [word if isinstance(word, str) else None for word in (runtime, interaction, active)]
            self.threads[thread] = (*words, selection if isinstance(selection, dict) else {})
        for ref, thread, payload in conn.execute(
            "SELECT provider_thread_id, thread_id, payload_json "
            "FROM orchestration_v2_projection_provider_threads ORDER BY updated_at"
        ):
            row = parsed_object(payload)
            native = row.get("nativeThreadRef")
            native = native.get("nativeId") if isinstance(native, dict) else None
            if not row and isinstance(payload, str):
                # A torn row still says whose session it is.
                native = next(iter(NATIVE_ID.findall(payload)), None)
            if not isinstance(native, str) or not native:
                continue
            self.known.add(native)
            active = self.threads.get(thread, (None, None, None, {}))[2]
            # The active provider thread's, else the newest one's.
            if ref == active or active is None or self.native.get(thread, (None, None))[0] != active:
                self.native[thread] = (ref, native)
                usage = row.get("contextUsage")
                self.context[thread] = usage if isinstance(usage, dict) else {}
        for thread, usage in self.context.items():
            model, window = self.model(thread), number(usage.get("maxTokens"))
            if model and window:
                self.windows[model] = window
        for thread, count in self.rows(
            "SELECT thread_id, COUNT(*) FROM orchestration_v2_projection_subagents WHERE status = 'running' GROUP BY thread_id"
        ):
            self.subagents[thread] = count
        for (thread,) in self.rows(
            "SELECT DISTINCT thread_id FROM orchestration_v2_projection_runs WHERE status IN ('starting', 'running')"
        ):
            self.running.add(thread)

    def rows(self, query):
        try:
            return self.conn.execute(query).fetchall()
        except sqlite3.OperationalError:
            return []

    def runs(self, key, state):
        """Whether the session is T3's: it names it, or it is likely to in a moment."""
        return (
            key in self.known
            or (state["host"] or "").startswith(T3_HOST)
            or (state["first"] or 0) > (NOW - T3_RECORDS_WITHIN) * 1000
        )

    def model(self, thread):
        model = self.threads.get(thread, (None, None, None, {}))[3].get("model")
        return model if isinstance(model, str) else None

    def effort(self, thread):
        options = self.threads.get(thread, (None, None, None, {}))[3].get("options")
        if isinstance(options, dict):
            options = [{"id": key, "value": value} for key, value in options.items()]
        for option in options if isinstance(options, list) else []:
            if isinstance(option, dict) and option.get("id") in ("effort", "reasoningEffort"):
                if isinstance(option.get("value"), str):
                    return option["value"][:TEXT_LIMIT]
        return None

    def state(self, thread):
        """The state of a thread whose native session was not read, from T3's turn items, and how
        long its calls took."""
        state = fresh_state()
        rows = self.rows_of(thread)
        own = Durations({})
        for item, kind, status, updated, payload in reversed(rows):
            at, payload = ms(updated), parsed_object(payload)
            record_at(state, at)
            if kind == "user_message":
                if payload.get("createdBy") != "agent":
                    prompted(state, at, payload.get("text"))
                continue
            if kind in NOT_TOOLS:
                continue
            tool, args = kind, payload.get("input")
            if kind == "dynamic_tool" and isinstance(payload.get("toolName"), str):
                tool = payload["toolName"]
            elif kind == "file_change":
                args = {"path": payload.get("fileName")}
            elif kind == "subagent":
                args = {"prompt": payload.get("prompt")}
            called(state, ms(payload.get("startedAt")) or at, item, tool, args)
            if status in ("completed", "failed", "interrupted", "cancelled"):
                error = json.dumps([payload.get(k) for k in ("output", "exitCode", "error")])
                ended(state, ms(payload.get("completedAt")) or at, item, status == "failed", error, own)
        if thread not in self.running:
            turn_over(state)
        return state, own

    def rows_of(self, thread):
        table = "orchestration_v2_projection_turn_items"
        query = "SELECT turn_item_id, type, status, updated_at, payload_json FROM %s WHERE thread_id = ? "
        query += "ORDER BY updated_at DESC, rowid DESC LIMIT %d"
        return self.conn.execute(query % (table, MAX_T3_ITEMS), (thread,)).fetchall()

    def signals(self, thread, last_at, native, durations):
        """`None` for a thread that was quiet for a day."""
        session = self.native.get(thread, (None, None))[1]
        found = native.get(session)
        if found is None and (ms(last_at) or 0) < (NOW - LIVE_SECONDS) * 1000:
            return None
        if found:
            signals = signals_of(found[1], found[2], durations)
        else:
            state, own = self.state(thread)
            # Its own calls count only here: kept, each run would count them again.
            for name in {call["head"] for call in state["open"].values()}:
                own.runs[name] = own.runs.get(name, []) + durations.runs.get(name, [])
            signals = signals_of(state, [], own)
            # T3 counts no tokens per call: what the thread spent is not known.
            signals.update(spent=None, last_hour=None)
        runtime, interaction = self.threads.get(thread, (None, None))[:2]
        signals["permission_mode"] = runtime or signals["permission_mode"]
        if isinstance(interaction, str):
            signals["plan_mode"] = interaction == "plan"
        signals["effort"] = signals["effort"] or self.effort(thread)
        signals["model"] = signals["model"] or self.model(thread)
        signals["subagents"] = max(signals["subagents"], self.subagents.get(thread, 0))
        usage = self.context.get(thread, {})
        signals["context_tokens"] = signals["context_tokens"] or number(usage.get("usedTokens")) or None
        signals["context_window"] = (
            signals["context_window"] or number(usage.get("maxTokens")) or self.windows.get(signals["model"])
        )
        return signals


def direct_threads(native, t3_sessions, durations):
    """The sessions no T3 thread runs, as threads of their own, the newest first. `t3_sessions` is
    `None` on a Box without T3."""
    found = [
        (key, agent, state, children)
        for key, (agent, state, children) in native.items()
        if (state["prompts"] or state["calls"] or state["contexts"]) and not (t3_sessions and t3_sessions.runs(key, state))
    ]
    found.sort(key=lambda one: (-(one[2]["last"] or 0), one[0]))
    threads = {}
    for key, agent, state, children in found[:MAX_DIRECT]:
        tool = state["tool"]
        signals = guarded(signals_of, state, children, durations)
        if signals is None:
            continue
        if signals["context_window"] is None and t3_sessions:
            signals["context_window"] = t3_sessions.windows.get(signals["model"])
        threads[key] = {
            "title": state["title"] or "",
            "agent": agent,
            "direct": True,
            "tool_calls": state["calls"],
            "tool_errors": state["errors"],
            "prompts": state["prompts"],
            "last_at": signals["last_record_at"],
            "last_tool": tool and {"at": iso(tool["at"] or state["last"]), "name": tool["name"], "text": tool["text"], "failed": tool["failed"]},
            "signals": signals,
        }
    return threads


def t3_signals(conn, threads, native, durations):
    """Gives T3's `threads` their signals and returns the sessions run without it."""
    sessions = T3Sessions(conn)
    for thread_id, thread in threads.items():
        signals = guarded(sessions.signals, thread_id, thread["last_at"], native, durations)
        if signals:
            thread["signals"] = signals
    # A conversation of agy that T3 runs under another id would show twice.
    if any(
        thread["agent"] == "antigravity" and sessions.native.get(thread_id, (None, None))[1] not in native
        for thread_id, thread in threads.items()
    ):
        sessions.known.update(key for key, (agent, _, _) in native.items() if agent == "agy")
    return direct_threads(native, sessions, durations)


def empty_t3():
    return {
        "tool_calls": 0,
        "tool_errors": 0,
        "prompts": 0,
        "last_prompt": None,
        "last_tool": None,
        "threads": {},
        "tools": {},
        "errors": [],
    }


def t3(native, durations):
    """The T3 part of the answer, and the sessions run without T3, which only T3's own list of its
    sessions can tell: none when it cannot be read."""
    path = HOME / ".t3" / "userdata" / "statev2.sqlite"
    result = empty_t3()
    if not path.is_file():
        return result, guarded(direct_threads, native, None, durations) or {}
    conn = sqlite3.connect("file:%s?mode=ro" % path, uri=True)
    conn.text_factory = lambda text: text.decode("utf-8", "replace")
    try:
        table = "orchestration_v2_projection_turn_items"
        not_tools = ",".join("?" * len(NOT_TOOLS))
        is_tool = "type NOT IN (%s)" % not_tools
        # A prompt is what a person sent. A subagent's task prompt (createdBy agent)
        # is already counted as its `subagent` tool call.
        valid = "CASE WHEN json_valid(payload_json) THEN payload_json END"
        is_prompt = "type = 'user_message' AND COALESCE(json_extract(%s, '$.createdBy'), '') <> 'agent'" % valid
        calls, errors, prompts = conn.execute(
            "SELECT COALESCE(SUM(%s), 0), COALESCE(SUM(%s AND status = 'failed'), 0), COALESCE(SUM(%s), 0) FROM %s"
            % (is_tool, is_tool, is_prompt, table),
            NOT_TOOLS + NOT_TOOLS,
        ).fetchone()
        result.update(tool_calls=calls, tool_errors=errors, prompts=prompts)

        row = conn.execute(
            "SELECT updated_at, json_extract(%s, '$.text') FROM %s WHERE rowid = "
            "(SELECT rowid FROM %s WHERE %s ORDER BY updated_at DESC LIMIT 1)" % (valid, table, table, is_prompt)
        ).fetchone()
        if row and ms(row[0]) is not None:
            result["last_prompt"] = {"at": row[0], "text": cut(row[1], first_line=True) or ""}

        row = conn.execute(
            "SELECT type, status, updated_at, payload_json FROM %s WHERE rowid = "
            "(SELECT rowid FROM %s WHERE %s ORDER BY updated_at DESC LIMIT 1)" % (table, table, is_tool),
            NOT_TOOLS,
        ).fetchone()
        if row and ms(row[2]) is not None:
            kind, status, at, payload = row
            result["last_tool"] = {"at": at, "kind": kind, "text": item_text(kind, payload) or "", "failed": status == "failed"}

        # The tool name: a dynamic tool's own name, else the item type.
        name = "CASE WHEN type = 'dynamic_tool' THEN COALESCE(json_extract(%s, '$.toolName'), type) ELSE type END" % valid
        for thread_id, t_calls, t_errors, t_prompts, last_at, title, provider in conn.execute(
            "SELECT a.*, t.title, t.default_provider FROM ("
            "SELECT thread_id, SUM(%s) AS calls, SUM(%s AND status = 'failed') AS errors, SUM(%s) AS prompts, "
            "MAX(updated_at) AS last_at "
            "FROM %s GROUP BY thread_id ORDER BY MAX(updated_at) DESC LIMIT %d) AS a "
            "LEFT JOIN orchestration_v2_projection_threads AS t ON t.thread_id = a.thread_id "
            "ORDER BY a.last_at DESC" % (is_tool, is_tool, is_prompt, table, MAX_THREADS),
            NOT_TOOLS + NOT_TOOLS,
        ):
            result["threads"][thread_id] = {
                "title": cut(title) or "",
                "agent": provider,
                "tool_calls": t_calls,
                "tool_errors": t_errors,
                "prompts": t_prompts,
                "last_at": last_at if ms(last_at) is not None else None,
                "last_tool": None,
            }

        # Each reported thread's newest tool call: its name and, as for the Box's last tool, its
        # text in one line, which the Kitchen redacts before it stores it.
        if result["threads"]:
            ids = list(result["threads"])
            for thread_id, tool, kind, payload, status, at in conn.execute(
                "SELECT thread_id, name, type, payload_json, status, updated_at FROM ("
                "SELECT thread_id, %s AS name, type, payload_json, status, updated_at, ROW_NUMBER() OVER ("
                "PARTITION BY thread_id ORDER BY updated_at DESC, rowid DESC) AS n "
                "FROM %s WHERE %s AND thread_id IN (%s)) WHERE n = 1"
                % (name, table, is_tool, ",".join("?" * len(ids))),
                NOT_TOOLS + tuple(ids),
            ):
                if ms(at) is None:
                    continue
                result["threads"][thread_id]["last_tool"] = {
                    "at": at,
                    "name": tool,
                    "text": item_text(kind, payload),
                    "failed": status == "failed",
                }

        for tool, t_calls, t_errors in conn.execute(
            "SELECT %s AS name, COUNT(*), SUM(status = 'failed') FROM %s WHERE %s GROUP BY name "
            "ORDER BY COUNT(*) DESC, name LIMIT %d" % (name, table, is_tool, MAX_TOOLS),
            NOT_TOOLS,
        ):
            result["tools"][tool] = {"calls": t_calls, "errors": t_errors}

        # Only when, what and where: the tool's input can hold secrets.
        result["errors"] = [
            {"at": at, "tool": tool, "thread": thread_id}
            for at, tool, thread_id in conn.execute(
                "SELECT updated_at, %s, thread_id FROM %s WHERE %s AND status = 'failed' "
                "ORDER BY updated_at DESC, turn_item_id DESC LIMIT %d" % (name, table, is_tool, MAX_ERRORS),
                NOT_TOOLS,
            )
        ]
        result["errors"] = [failed for failed in result["errors"] if ms(failed["at"]) is not None]
        return result, guarded(t3_signals, conn, result["threads"], native, durations) or {}
    finally:
        conn.close()


# --- cache and main -----------------------------------------------------------------


def load_cache():
    try:
        cache = parsed_object(CACHE_PATH.read_text())
        if cache.get("version") == CACHE_VERSION:
            return cache
    except (OSError, ValueError):
        pass
    return {}


def save_cache(cache):
    try:
        CACHE_PATH.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=str(CACHE_PATH.parent), prefix=".activity-")
        with os.fdopen(fd, "w") as f:
            json.dump(cache, f, separators=(",", ":"))
        os.replace(tmp, str(CACHE_PATH))
    except OSError:
        pass


def section(cache, name):
    value = cache.get(name)
    return value if isinstance(value, dict) else {}


def main():
    cache = load_cache()
    agents, models, new_cache, native = {}, {}, {"version": CACHE_VERSION}, {}
    durations = Durations(section(cache, "durations"))
    for name, scan in (("claude", claude), ("codex", codex), ("agy", agy)):
        try:
            sessions, by_model, entries, live = scan(section(cache, name), durations)
        except Exception:
            continue
        new_cache[name] = entries
        native.update((key, (name, state, children)) for key, (state, children) in live.items())
        if sessions:
            agents[name] = {
                "input": sum(m[0] for m in by_model.values()),
                "output": sum(m[1] for m in by_model.values()),
            }
            models[name] = {
                model: {"input": a, "output": b, "cached": c} for model, (a, b, c) in sorted(by_model.items())
            }
    new_cache["durations"] = durations.runs
    save_cache(new_cache)
    if UNREAD:
        sys.exit("activity: not everything was read yet; the next run goes on")

    try:
        activity, direct = t3(native, durations)
    except sqlite3.Error:
        activity, direct = empty_t3(), {}
    activity["threads"].update(direct)
    print(json.dumps(printable(dict(agents=agents, models=models, **activity)), separators=(",", ":")))


if __name__ == "__main__":
    main()

"""A Box's agent activity, printed as one JSON object.

The Kitchen's sampler sends this script on stdin to each running Box every minute
(`sc connect <box> python3 -`). It prints the cumulative tokens of every agent the
Box used (Claude Code, Codex, agy), and from T3 the tool calls, failed tool calls,
prompts, the newest prompt and the newest tool call. Stdlib only.

Transcripts grow to hundreds of MB, so ~/.cache/kitchen/activity.json remembers how
far each transcript was read and what it summed to; a run reads appended lines only.
"""

import json
import os
import sqlite3
import tempfile
from collections import OrderedDict
from pathlib import Path

HOME = Path.home()
CACHE_PATH = HOME / ".cache" / "kitchen" / "activity.json"
CACHE_VERSION = 1
TEXT_LIMIT = 200
# Claude Code writes one record per content block, all with the same message id and
# usage. They are adjacent, so the newest ids of a transcript are enough to dedupe
# across the boundary between two runs.
CLAUDE_TAIL = 64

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


def one_line(text, first_line=False):
    if not isinstance(text, str):
        return None
    if first_line:
        text = next((line for line in text.splitlines() if line.strip()), "")
    text = " ".join(text.split())
    return text[:TEXT_LIMIT] or None


# --- incremental JSONL transcripts -------------------------------------------------


def read_appended(path, entry, fresh, handle):
    """Feed the complete lines appended since `entry` was saved to `handle`."""
    st = os.stat(path)
    if (
        not isinstance(entry, dict)
        or entry.get("inode") != st.st_ino
        or not isinstance(entry.get("offset"), int)
        or st.st_size < entry["offset"]
    ):
        entry = fresh()
        entry["inode"] = st.st_ino
    offset = entry["offset"]
    with open(path, "rb") as f:
        f.seek(offset)
        for line in f:
            if not line.endswith(b"\n"):
                break
            offset += len(line)
            handle(entry, line)
    entry["offset"] = offset
    return entry


def fresh_claude():
    return {"offset": 0, "input": 0, "output": 0, "tail": []}


def claude_line(entry, line):
    if b'"usage"' not in line:
        return
    try:
        record = json.loads(line)
    except ValueError:
        return
    if not isinstance(record, dict) or record.get("type") != "assistant":
        return
    message = record.get("message")
    if not isinstance(message, dict):
        return
    msg_id, usage = message.get("id"), message.get("usage")
    if not isinstance(msg_id, str) or not isinstance(usage, dict):
        return
    tokens_in = sum(
        int(usage.get(k) or 0)
        for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")
    )
    tokens_out = int(usage.get("output_tokens") or 0)
    tail = OrderedDict((i, (a, b)) for i, a, b in entry["tail"])
    seen_in, seen_out = tail.pop(msg_id, (0, 0))
    # A repeated id adds only what grew, should a later block carry a larger usage.
    entry["input"] += max(0, tokens_in - seen_in)
    entry["output"] += max(0, tokens_out - seen_out)
    tail[msg_id] = (max(seen_in, tokens_in), max(seen_out, tokens_out))
    while len(tail) > CLAUDE_TAIL:
        tail.popitem(last=False)
    entry["tail"] = [[i, a, b] for i, (a, b) in tail.items()]


def fresh_codex():
    return {"offset": 0, "input": 0, "output": 0}


def codex_line(entry, line):
    # Each token_count event carries the session's running total; the newest wins.
    if b'"token_count"' not in line:
        return
    try:
        payload = json.loads(line).get("payload") or {}
        total = (payload.get("info") or {}).get("total_token_usage")
    except (ValueError, AttributeError):
        return
    if payload.get("type") == "token_count" and isinstance(total, dict):
        entry["input"] = int(total.get("input_tokens") or 0)
        entry["output"] = int(total.get("output_tokens") or 0)


def transcripts(pattern_root, glob, old, fresh, handle):
    """Sum the transcripts under `pattern_root`; return (sessions, input, output, cache)."""
    new, sessions, tokens_in, tokens_out = {}, 0, 0, 0
    if not pattern_root.is_dir():
        return 0, 0, 0, new
    for path in sorted(pattern_root.glob(glob)):
        key = str(path)
        try:
            entry = read_appended(path, old.get(key), fresh, handle)
        except OSError:
            continue
        new[key] = entry
        sessions += 1
        tokens_in += entry["input"]
        tokens_out += entry["output"]
    return sessions, tokens_in, tokens_out, new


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
    """
    usage = pb_message(blob, 1)
    usage = pb_message(usage, 4) if usage is not None else None
    if usage is None:
        return 0, 0
    counts = {f: v for f, wire, v in pb_fields(usage) if wire == 0}
    return counts.get(2, 0) + counts.get(5, 0), counts.get(3, 0)


def agy_db(path):
    conn = sqlite3.connect("file:%s?mode=ro" % path, uri=True)
    try:
        tokens_in = tokens_out = 0
        for (blob,) in conn.execute("SELECT data FROM gen_metadata"):
            if isinstance(blob, bytes):
                try:
                    a, b = agy_usage(blob)
                except (ValueError, IndexError):
                    continue
                tokens_in += a
                tokens_out += b
        return tokens_in, tokens_out
    finally:
        conn.close()


def file_sig(path):
    sig = []
    for p in (path, Path(str(path) + "-wal")):
        try:
            st = os.stat(p)
            sig += [st.st_mtime_ns, st.st_size]
        except OSError:
            sig += [0, 0]
    return sig


def agy(old):
    root = HOME / ".gemini" / "antigravity-cli" / "conversations"
    new, sessions, tokens_in, tokens_out = {}, 0, 0, 0
    if not root.is_dir():
        return 0, 0, 0, new
    for path in sorted(root.glob("*.db")):
        key, sig = str(path), file_sig(path)
        entry = old.get(key)
        if not isinstance(entry, dict) or entry.get("sig") != sig:
            try:
                a, b = agy_db(path)
            except sqlite3.Error:
                continue
            entry = {"sig": sig, "input": a, "output": b}
        new[key] = entry
        sessions += 1
        tokens_in += entry["input"]
        tokens_out += entry["output"]
    return sessions, tokens_in, tokens_out, new


# --- T3: tool calls, errors, prompts ------------------------------------------------


def tool_text(kind, payload):
    if kind == "command_execution":
        return one_line(payload.get("input"))
    if kind == "file_change":
        return one_line(payload.get("fileName"))
    if kind == "subagent":
        return one_line(payload.get("prompt"), first_line=True)
    if kind == "dynamic_tool":
        name = payload.get("toolName") or ""
        args = payload.get("input")
        if isinstance(args, dict):
            for k in ("file_path", "command", "pattern", "url", "query", "path"):
                if isinstance(args.get(k), str):
                    return one_line("%s %s" % (name, args[k]))
        return one_line(name)
    for k in ("input", "fileName", "toolName", "query", "title", "prompt"):
        text = one_line(payload.get(k))
        if text:
            return text
    return None


def t3():
    path = HOME / ".t3" / "userdata" / "statev2.sqlite"
    result = {"tool_calls": 0, "tool_errors": 0, "prompts": 0, "last_prompt": None, "last_tool": None}
    if not path.is_file():
        return result
    conn = sqlite3.connect("file:%s?mode=ro" % path, uri=True)
    try:
        table = "orchestration_v2_projection_turn_items"
        not_tools = ",".join("?" * len(NOT_TOOLS))
        is_tool = "type NOT IN (%s)" % not_tools
        # A prompt is what a person sent. A subagent's task prompt (createdBy agent)
        # is already counted as its `subagent` tool call.
        is_prompt = "type = 'user_message' AND COALESCE(json_extract(payload_json, '$.createdBy'), '') <> 'agent'"
        calls, errors, prompts = conn.execute(
            "SELECT COALESCE(SUM(%s), 0), COALESCE(SUM(%s AND status = 'failed'), 0), COALESCE(SUM(%s), 0) FROM %s"
            % (is_tool, is_tool, is_prompt, table),
            NOT_TOOLS + NOT_TOOLS,
        ).fetchone()
        result.update(tool_calls=calls, tool_errors=errors, prompts=prompts)

        row = conn.execute(
            "SELECT updated_at, json_extract(payload_json, '$.text') FROM %s WHERE rowid = "
            "(SELECT rowid FROM %s WHERE %s ORDER BY updated_at DESC LIMIT 1)" % (table, table, is_prompt)
        ).fetchone()
        if row:
            result["last_prompt"] = {"at": row[0], "text": one_line(row[1], first_line=True)}

        row = conn.execute(
            "SELECT type, status, updated_at, payload_json FROM %s WHERE rowid = "
            "(SELECT rowid FROM %s WHERE %s ORDER BY updated_at DESC LIMIT 1)" % (table, table, is_tool),
            NOT_TOOLS,
        ).fetchone()
        if row:
            kind, status, at, payload = row
            try:
                payload = json.loads(payload)
            except ValueError:
                payload = None
            text = tool_text(kind, payload) if isinstance(payload, dict) else None
            result["last_tool"] = {"at": at, "kind": kind, "text": text, "failed": status == "failed"}
        return result
    finally:
        conn.close()


# --- cache and main -----------------------------------------------------------------


def load_cache():
    try:
        cache = json.loads(CACHE_PATH.read_text())
        if isinstance(cache, dict) and cache.get("version") == CACHE_VERSION:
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
    agents, new_cache = {}, {"version": CACHE_VERSION}
    sources = (
        ("claude", "claude", lambda old: transcripts(HOME / ".claude" / "projects", "**/*.jsonl", old, fresh_claude, claude_line)),
        ("codex", "codex", lambda old: transcripts(HOME / ".codex" / "sessions", "**/rollout-*.jsonl", old, fresh_codex, codex_line)),
        ("agy", "agy", agy),
    )
    for name, key, scan in sources:
        try:
            sessions, tokens_in, tokens_out, entries = scan(section(cache, key))
        except (OSError, sqlite3.Error, ValueError, TypeError, KeyError):
            continue
        new_cache[key] = entries
        if sessions:
            agents[name] = {"input": tokens_in, "output": tokens_out}
    save_cache(new_cache)

    try:
        activity = t3()
    except sqlite3.Error:
        activity = {"tool_calls": 0, "tool_errors": 0, "prompts": 0, "last_prompt": None, "last_tool": None}
    print(json.dumps(dict(agents=agents, **activity), separators=(",", ":")))


if __name__ == "__main__":
    main()

"""Counts what the Dashboard benchmark's curl read from /dashboard/stream (#567): one JSON line.

  python3 -I stream.py <file> <mode> <activity> <window seconds> "<status> <seconds> <content type> exit=<n>"

Bytes are counted as they arrived. Events are the complete blocks (a block ends with a blank line,
LF or CRLF); a block cut off at the end is counted as `partial`, and a block of comment lines
(`: ...`) as `comment`. The rate after the first frame is over the time curl read, so a stream that
ended early is not spread over the whole window, and it is null without a complete first frame.
`settled` is false when the sample before the phase stored no activity, so the stand-in's new
answers may fall inside the window.
"""

import json
import re
import sys

END = re.compile(rb"\r?\n\r?\n")


def blocks(data):
    """(name, bytes with its end, offset after it) of each complete block, and the bytes of a cut-off one."""
    out, at = [], 0
    for end in END.finditer(data):
        block = data[at:end.start()]
        size = end.end() - at
        at = end.end()
        lines = [line.rstrip(b"\r") for line in block.split(b"\n") if line.strip()]
        if not lines:
            continue
        if all(line.startswith(b":") for line in lines):
            name = "comment"
        else:
            name = next((line[6:].strip().decode() for line in lines if line.startswith(b"event:")), "message")
        out.append((name, size, at))
    return out, len(data) - at


def main(path, mode, activity, window, head):
    parts = head.split()
    exit_code = next((int(p[5:]) for p in parts if p.startswith("exit=")), None)
    settled = next((p[8:] == "true" for p in parts if p.startswith("settled=")), None)
    parts = [p for p in parts if not p.startswith(("exit=", "settled="))]
    status = parts[0] if parts else "000"
    took = float(parts[1]) if len(parts) > 1 else 0.0
    streamed = len(parts) > 2 and parts[2].startswith("text/event-stream")
    row = {"mode": mode, "phase": "stream", "activity": activity, "seconds": float(window), "status": status,
           "streamed": streamed, "read_seconds": round(took, 1), "curl_exit": exit_code, "settled": settled,
           # 28 is curl's --max-time: the stream lasted the whole window.
           "ended_early": exit_code != 28}
    if streamed:
        data = open(path, "rb").read()
        found, partial = blocks(data)
        events, sizes, first, first_end = {}, {}, None, None
        for name, size, after in found:
            events[name] = events.get(name, 0) + 1
            sizes[name] = sizes.get(name, 0) + size
            if first is None and name == "frame":
                first, first_end = size, after
        if partial:
            events["partial"] = 1
            sizes["partial"] = partial
        rate = None
        if first is not None and took > 0:
            rate = round((len(data) - first_end) * 60 / took)
        row.update(bytes=len(data), first_frame_bytes=first, events=events, bytes_by_event=sizes,
                   bytes_per_minute_after_first=rate)
    print(json.dumps(row))


if __name__ == "__main__":
    main(*sys.argv[1:6])

"""Turns the Dashboard benchmark's raw lines into a Markdown table per mode (stdout) and one JSON
file, so the numbers paste into a pull request.

  python3 -I report.py <raw.jsonl> <results.json>
"""

import json
import statistics
import sys

GROUPS = ["boxes_status", "boxes_t3", "warnings_count", "inertia_dashboard", "other"]


def spread(values):
    """`median (min to max)` of the numbers that are there, `n/a` with none."""
    values = [v for v in values if v is not None]
    if not values:
        return "n/a", None
    median = statistics.median(values)
    text = f"{median:,.0f}" if len(values) == 1 or min(values) == max(values) else (
        f"{median:,.0f} ({min(values):,.0f} to {max(values):,.0f})")
    return text, {"median": median, "min": min(values), "max": max(values), "n": len(values)}


def calls(counts):
    shown = ", ".join(f"{kind} {n}" for kind, n in sorted(counts.items()) if kind != "total")
    return f"{counts.get('total', 0)} ({shown})" if shown else "0"


def main(raw, path):
    rows = [json.loads(line) for line in open(raw) if line.strip()]
    modes = list(dict.fromkeys(row["mode"] for row in rows))
    results = {}
    for mode in modes:
        idle = next((r for r in rows if r["mode"] == mode and r["phase"] == "idle"), None)
        server = next((r for r in rows if r["mode"] == mode and r["phase"] == "server"), None)
        loads = [r for r in rows if r["mode"] == mode and r["phase"] == "browser"]
        streams = [r for r in rows if r["mode"] == mode and r["phase"] == "stream"]
        table = []
        summary = {"idle": idle, "server": server, "loads": loads, "browser": {}, "streams": streams}

        def add(name, text, value=None, key=None):
            table.append((name, text))
            if key:
                summary["browser"][key] = value

        if idle:
            table.append((f"idle {idle['seconds']:.0f} s: sc calls", calls(idle["sc_calls"])))
            table.append((f"idle {idle['seconds']:.0f} s: GitHub answers", str(idle["github_answers"])))
        if server:
            n = server["runs"]
            table.append((f"GET / time to first byte, ms (median, max of {n})",
                          f"{server['ttfb_ms_median']:,} median, {server['ttfb_ms_max']:,} max"))
            table.append(("GET / HTTP status", ", ".join(server["statuses"])))
            table.append(("GET / bytes, identity / Accept-Encoding gzip, br",
                          f"{server['bytes_identity']:,} / {server['bytes_compressed']:,} ({server['content_encoding']})"))
            table.append((f"GET / sc calls and GitHub answers, total of {n + 2} requests (background included)",
                          f"sc {server['sc_calls_total']}, GitHub {server['github_answers_total']}"))
        if loads:
            k = len(loads)
            table.append(("browser: document HTTP status",
                          ", ".join(sorted({str(r.get("document_status")) for r in loads}))))
            add(f"browser: navigation to document response end, ms ({k} loads)",
                *spread([r["document_ms"] for r in loads]), key="document_ms")
            add("browser: last Box card complete, ms", *spread([r["last_card_ms"] for r in loads]), key="last_card_ms")
            unsettled = sum(not r["cards_settled"] for r in loads)
            if unsettled:
                table.append(("browser: loads whose cards never settled", str(unsettled)))
            for group in GROUPS:
                add(f"browser: requests started in window, {group}",
                    *spread([r["requests"].get(group, 0) for r in loads]), key=f"requests_{group}")
            add("browser: requests still unanswered at the window's end",
                *spread([r.get("unfinished", 0) for r in loads]), key="unfinished")
            add("browser: bytes transferred (headers included, cache hits 0), document + completed requests",
                *spread([r.get("bytes_transferred") for r in loads]), key="bytes_transferred")
            add("browser: body bytes as sent (encoded), document + completed requests",
                *spread([r["bytes_encoded"] for r in loads]), key="bytes_encoded")
            add("browser: bytes decoded, document + completed requests", *spread([r["bytes_decoded"] for r in loads]),
                key="bytes_decoded")
            add("browser: DOM elements once complete", *spread([r["dom_elements"] for r in loads]), key="dom_elements")
            add("browser: sc calls in window (background included)",
                *spread([r["sc_calls"].get("total", 0) for r in loads]), key="sc_calls")
            for kind in sorted({kind for r in loads for kind in r["sc_calls"] if kind != "total"}):
                add(f"browser: sc calls in window, {kind}", *spread([r["sc_calls"].get(kind, 0) for r in loads]),
                    key=f"sc_calls_{kind}")
            add("browser: GitHub answers in window", *spread([r["github_answers"] for r in loads]),
                key="github_answers")
        for stream in streams:
            label = f"stream, {stream['activity']}, {stream['seconds']:.0f} s"
            if not stream["streamed"]:
                table.append((label, f"no stream (HTTP {stream['status']})"))
                continue
            events = ", ".join(f"{name} {n}" for name, n in sorted(stream["events"].items()))
            if stream.get("settled") is False:
                table.append((f"{label}: not settled", "the sample before it stored no activity; the change of answers may be counted"))
            if stream.get("ended_early"):
                table.append((f"{label}: ended early",
                              f"after {stream['read_seconds']} s (curl exit {stream['curl_exit']})"))
            first, rate = stream["first_frame_bytes"], stream["bytes_per_minute_after_first"]
            table.append((f"{label}: first frame bytes", "none" if first is None else f"{first:,}"))
            table.append((f"{label}: bytes a minute after the first frame", "n/a" if rate is None else f"{rate:,}"))
            table.append((f"{label}: events", events))
        results[mode] = summary
        print(f"\n### Mode `{mode}`\n")
        print("| Measure | Value |")
        print("| --- | --- |")
        for name, text in table:
            print(f"| {name} | {text} |")
    json.dump(results, open(path, "w"), indent=2)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])

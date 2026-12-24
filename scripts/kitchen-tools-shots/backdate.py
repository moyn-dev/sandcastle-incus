"""Moves the times of the cached upstream answers back, as if the refresh had run that long ago, so
a lookup that fails in the next refresh shows a last answer of a plausible age (#576).

  python3 -I backdate.py <database.sqlite> <minutes>

The cache rows are `cache` (key, value JSON, expiration) of the `database` store; the entries are
upstream.rs's Releases, Branch and Listed, whose `checked_at` and `answered_at` are RFC 3339 times.
"""

import datetime
import json
import sqlite3
import sys


def shift(text, minutes):
    at = datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))
    return (at - datetime.timedelta(minutes=minutes)).astimezone(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def main(path, minutes):
    db = sqlite3.connect(path)
    rows = db.execute("select key, value from cache where key like '%upstream:%'").fetchall()
    moved = 0
    for key, value in rows:
        entry = json.loads(value)
        if not isinstance(entry, dict):
            continue
        for field in ("checked_at", "answered_at"):
            if isinstance(entry.get(field), str):
                entry[field] = shift(entry[field], minutes)
        db.execute("update cache set value = ? where key = ?", (json.dumps(entry), key))
        moved += 1
    db.commit()
    if moved == 0:
        sys.exit("backdate: no upstream entry in the cache; did the refresh run?")
    print(f"backdate: {moved} upstream entries moved back {minutes} minutes")


if __name__ == "__main__":
    main(sys.argv[1], float(sys.argv[2]))

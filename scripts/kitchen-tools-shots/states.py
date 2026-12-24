"""Writes the last state of each fleet Box into `box_states` (kitchen/src/actions/box_changes/state.rs)
for the Tools page screenshots (#576): the profiles of catalog.PROFILES, observed some time ago.
The Boxes themselves are seed.py's (scripts/kitchen-dashboard-bench); run it first.

  python3 -I states.py <database.sqlite>
"""

import json
import os
import sqlite3
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import catalog  # noqa: E402


def stamp(epoch):
    # As the Kitchen's sqlite rows have it (seed.py writes the same form).
    return time.strftime("%Y-%m-%d %H:%M:%S", time.gmtime(epoch))


def main(path):
    db = sqlite3.connect(path)
    ids = dict(db.execute("select machine, id from boxes"))
    missing = set(catalog.PROFILES) - ids.keys()
    if missing:
        sys.exit(f"states: no Box record for {', '.join(sorted(missing))}; run seed.py first")
    now = time.time()
    db.execute("delete from box_states")
    for machine, (profile, hours) in catalog.PROFILES.items():
        db.execute(
            "insert into box_states (box_id, state, observed_at) values (?, ?, ?)",
            (ids[machine], json.dumps(catalog.state(profile, now)), stamp(now - hours * 3600)),
        )
    db.commit()
    silent = sorted(ids.keys() - catalog.PROFILES.keys())
    print(f"states: {len(catalog.PROFILES)} Boxes reported; never reported: {', '.join(silent)}")


if __name__ == "__main__":
    main(sys.argv[1])

"""Seeds the scratch Kitchen database of the Dashboard benchmark (#567) with the 20 Box records of
fleet.py and one finished launch job each. The people are already users: the bench signs each in
through simulated GitHub first, so their rows are the Kitchen's own.

  python3 -I seed.py <database.sqlite>
"""

import os
import sqlite3
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fleet  # noqa: E402


def main(path):
    db = sqlite3.connect(path)
    users = dict(db.execute("select login, id from users"))
    missing = {fleet.ME, fleet.OTHER} - users.keys()
    if missing:
        sys.exit(f"seed: not signed in yet: {', '.join(sorted(missing))}")
    db.execute("delete from box_jobs")
    db.execute("delete from boxes")
    for i, box in enumerate(fleet.BOXES):
        launched = f"2026-12-{10 + i % 12:02d} {8 + i % 10:02d}:00:00"
        ended = f"2026-12-{10 + i % 12:02d} {8 + i % 10:02d}:04:00"
        number = box["number"]
        title = None if box["kind"] == "repo" else f"Simulated {'pull request' if box['kind'] == 'pull' else 'issue'} {number}"
        cur = db.execute(
            "insert into boxes (machine, user_id, owner, repo, kind, number, branch, title, launched_at, last_launch,"
            " paired_at, created_at, updated_at, target_state, work, work_checked_at)"
            " values (?, ?, ?, ?, ?, ?, ?, ?, ?, 'done', ?, ?, ?, ?, ?, ?)",
            (box["machine"], users[box["login"]], fleet.ORG, box["repo"], box["kind"], number, box["branch"], title,
             launched, ended, launched, ended, None if box["kind"] == "repo" else "open",
             "not_pushed" if i % 3 == 0 else "clean", ended),
        )
        db.execute(
            "insert into box_jobs (kind, machine, user_id, owner, repo, state, exit, started_at, ended_at,"
            " created_at, updated_at, box_id) values ('launch', ?, ?, ?, ?, 'done', 0, ?, ?, ?, ?, ?)",
            (box["machine"], users[box["login"]], fleet.ORG, box["repo"], launched, ended, launched, ended,
             cur.lastrowid),
        )
    db.commit()
    print(f"seed: {len(fleet.BOXES)} Boxes, {len(fleet.BOXES)} launch jobs")


if __name__ == "__main__":
    main(sys.argv[1])

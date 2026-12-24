"""The 20 Boxes the Dashboard benchmark (#567) shows: one definition that the seed, the
simulated sign-in and the stand-in `sc` all read, so the records, GitHub and Sandcastle agree."""

ORG = "bench-org"
ME = "ada"  # the signed-in person
OTHER = "bob"  # another person, whose Boxes are in a repository ada can read
PROJECT = "/bench/acme/boxes"


def _box(login, repo, kind, number=None, running=True, branch=None):
    if kind == "repo":
        machine = f"{login}-{repo}"
    elif kind == "pull":
        machine = f"{login}-{repo}-pr{number}"
    else:
        machine = f"{login}-{repo}-{number}"
    return {
        "machine": machine,
        "login": login,
        "repo": repo,
        "kind": kind,
        "number": number,
        "running": running,
        "branch": branch or (f"simulated/{number}" if kind == "pull" else f"box/{machine}"),
    }


BOXES = [
    # ada: 16 Boxes in 4 repositories, issues, pull requests and repository Boxes.
    _box(ME, "kitchen", "issues", 101, branch="ada/kitchen-101"),
    _box(ME, "kitchen", "issues", 102),
    _box(ME, "kitchen", "issues", 103),
    _box(ME, "kitchen", "issues", 104),
    _box(ME, "kitchen", "issues", 105),
    _box(ME, "kitchen", "pull", 201),
    _box(ME, "kitchen", "pull", 202),
    _box(ME, "kitchen", "pull", 203),
    _box(ME, "api", "issues", 11),
    _box(ME, "api", "issues", 12, running=False),
    _box(ME, "api", "pull", 31),
    _box(ME, "api", "repo"),
    _box(ME, "web", "issues", 7),
    _box(ME, "web", "pull", 21),
    _box(ME, "docs", "repo"),
    _box(ME, "docs", "issues", 3, running=False),
    # bob: 4 Boxes in repositories ada can read.
    _box(OTHER, "kitchen", "issues", 150),
    _box(OTHER, "kitchen", "pull", 250),
    _box(OTHER, "api", "repo"),
    _box(OTHER, "api", "issues", 13, running=False),
]

REPOS = sorted({b["repo"] for b in BOXES})


def sign_in_fields(login):
    """The `/auth/simulate` form of a person: repositories, issues and pull requests, with a
    spread of pull request states so the cards show each kind."""
    full = lambda repo, n: f"{ORG}/{repo}#{n}"
    issues = [full(b["repo"], b["number"]) for b in BOXES if b["kind"] == "issues"]
    pulls = [full(b["repo"], b["number"]) for b in BOXES if b["kind"] == "pull"]
    # The issue Box ada-kitchen-101 has a pull request opened from its branch.
    pulls.append(full("kitchen", 204))
    fields = {
        "login": login,
        "issues": ",".join(issues),
        "pulls": ",".join(pulls),
        "heads": f"{full('kitchen', 204)}=ada/kitchen-101",
        "drafts": full("kitchen", 202),
        "failing": ",".join([full("kitchen", 203), full("api", 31)]),
        "pending": full("web", 21),
        "approved": full("kitchen", 201),
        "changes_requested": full("kitchen", 250),
        "conflicts": full("api", 31),
    }
    if login == ME:
        fields["write"] = ",".join(f"{ORG}/{r}" for r in REPOS)
    else:
        fields["write"] = ",".join(f"{ORG}/{r}" for r in ("kitchen", "api"))
    return fields


LONG_TITLES = [
    "Make the Kitchen Dashboard fast and live: measure every page load before and after each change",
    "Investigate why the status poll of every Box card asks GitHub for the same pull request twice a minute",
    "Refactor the T3 attention tick so a Box that never answers holds up no other Box in the same batch",
    "Write the end-to-end protocol for launching a pull request Box from a fork and what the person sees",
    "Fix flaky test: the warnings tick writes a looping warning before the activity sample has its signals",
    "Add a phone layout for the Box card's buttons so the terminal and the T3 links fit at 390 pixels",
    "Review the migration that adds instance numbers to box records and what an old Kitchen reads from it",
]


def threads(index):
    """A running Box's T3 threads: 2 to 4, some waiting, one looping (Box 1), long titles."""
    count = 2 + index % 3
    out = []
    for k in range(count):
        tid = f"t-{index:02d}-{k}"
        title = LONG_TITLES[(index + k) % len(LONG_TITLES)]
        thread = {"id": tid, "title": title, "status": "ready", "since": None, "request": None,
                  "pendingRuntimeRequest": None, "pendingBackgroundTasks": []}
        if k == 0 and index % 4 == 0:
            thread.update(status="running", activityRunStatus="waiting",
                          pendingRuntimeRequest={"kind": "user_input"},
                          since="2026-12-23T10:00:00Z",
                          request="Should I also change the phone layout, or keep this pull request to the desktop?")
        elif k == 0 and index == 1:
            thread.update(status="running", activityRunStatus="running")  # looping, by its signals
        elif k == 1:
            thread.update(status="running", activityRunStatus="running")
        elif k == 2:
            thread.update(status="running", activityRunStatus="running",
                          pendingBackgroundTasks=[{"kind": "subagent"}, {"kind": "command"}])
        out.append(thread)
    return out


if __name__ == "__main__":
    # `python3 -I fleet.py sign-in <login>`: the person's `/auth/simulate` fields, one `name=value` a line.
    import sys

    for name, value in sign_in_fields(sys.argv[2]).items():
        print(f"{name}={value}")

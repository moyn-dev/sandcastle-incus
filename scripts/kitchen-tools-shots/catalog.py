"""What the Tools page screenshots (#576) show: the releases the fake upstream lists, the two Box
image builds the stand-in `sc` names, and the state each fleet Box reports. One definition, so
upstream.py, sc_images.py and states.py agree on which version is the newest.

Fleet Boxes, names and owners come from scripts/kitchen-dashboard-bench/fleet.py.
"""

import os
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "kitchen-dashboard-bench"))
import fleet  # noqa: E402,F401  (re-exported for the helpers)

DAY = 86_400

# GitHub releases per repository, newest first: (version, days before now it came out).
# The tag is prefix + version. Every repository of images/box/mise.toml and plugins.toml is here;
# any other repository answers GENERIC.
RELEASES = {
    "anthropics/claude-code": ("v", [("2.1.341", 0.4), ("2.1.340", 1.5), ("2.1.338", 3), ("2.1.336", 6), ("2.1.333", 10)]),
    "openai/codex": ("rust-v", [("0.180.0", 0.6), ("0.179.0", 2), ("0.178.1", 4), ("0.177.3", 7), ("0.176.0", 9),
                                ("0.175.0", 12), ("0.174.0", 15), ("0.173.0", 19)]),
    "cli/cli": ("v", [("2.83.2", 2), ("2.83.1", 8), ("2.83.0", 15)]),
    "pingdotgg/t3code": ("v", [("0.1.17", 1), ("0.1.16", 4), ("0.1.15", 8), ("0.1.14", 13)]),
    "herdrdev/herdr": ("v", [("0.7.2", 3), ("0.7.1", 11), ("0.7.0", 20)]),
    "moyn-dev/homebrew-jot": ("v", [("0.4.1", 5), ("0.4.0", 18)]),
    "superradcompany/microsandbox": ("v", [("0.3.9", 2), ("0.3.8", 9), ("0.3.7", 16)]),
    "google-antigravity/antigravity-cli": ("v", [("1.12.0", 1), ("1.11.2", 6), ("1.11.1", 12)]),
    "moyn-dev/sandcastle-incus": ("v", [("0.95.0", 1), ("0.94.1", 3), ("0.94.0", 6), ("0.93.0", 10)]),
    "michael-denyer/pstack-claude": ("v", [("0.9.192", 0.8), ("0.9.191", 2), ("0.9.190", 4), ("0.9.188", 8)]),
    "mattpocock/skills": ("v", [("1.3.4", 3), ("1.3.3", 9), ("1.3.2", 14)]),
    "DietrichGebert/ponytail": ("v", [("5.4.2", 2), ("5.4.1", 6), ("5.4.0", 12)]),
}
GENERIC = ("v", [("1.0.4", 2), ("1.0.3", 9), ("1.0.2", 20)])
# A prerelease the Kitchen must pass over, listed first where a repository publishes them.
PRERELEASES = {"openai/codex": "rust-v0.181.0-alpha.3", "pingdotgg/t3code": "v0.1.18-nightly.20261224.6702"}
# mise's `matching` for sandcastle-incus: the CLI's assets carry "sandcastle", the Kitchen's do not.
ASSETS = {"moyn-dev/sandcastle-incus": ["sandcastle_{v}_linux_amd64.tar.gz", "kitchen-linux-amd64.tar.gz", "checksums.txt"]}

# Skill sets: the branch head, and the commit the image carries (older).
SET_HEAD = "5f0c2a9e41d7b3c8e6a1f09d2b7c4e8a3d6f1b20"
SET_OLD = "b4260d887cf22bd26617cdf86847138577d46414"
SET_COMMITS = [  # oldest first, between SET_OLD and SET_HEAD
    ("Add a skill for reading CI logs", 3),
    ("Tighten the review skill's wording", 2),
    ("Fix the handoff skill's link to its template", 1),
]

NPM = {"t3": "0.1.17"}
NODE = [("25.2.0", "2026-12-16"), ("24.24.0", "2026-12-10"), ("24.23.0", "2026-11-25"), ("22.21.0", "2026-11-12")]
ONE_PASSWORD = "2.33.1"

# Newest of each mise tool, as the refresh will find it.
NEWEST = {
    "claude": "2.1.341",
    "codex": "0.180.0",
    "gh": "2.83.2",
    "github:moyn-dev/homebrew-jot": "0.4.1",
    "github:superradcompany/microsandbox": "0.3.9",
    "github:google-antigravity/antigravity-cli": "1.12.0",
    "node": "24.24.0",
    "npm:t3": "0.1.17",
    "github:moyn-dev/sandcastle-incus": "0.95.0",
    "aqua:1password/cli": "2.33.1",
    "aqua:herdrdev/herdr": "0.7.2",
}
PLUGINS = {  # name: (plugin id, codex key, newest, older)
    "pstack": ("pstack@pstack-claude", "pstack-claude/pstack", "0.9.192", "0.9.188"),
    "mattpocock-skills": ("mattpocock-skills@mattpocock", "mattpocock/mattpocock-skills", "1.3.4", "1.3.2"),
    "ponytail": ("ponytail@ponytail", "ponytail/ponytail", "5.4.2", "5.4.0"),
}

# The Box image: two builds, the newer named by kitchen-box-latest. (alias suffix age in hours, tools)
IMAGE_NEW_HOURS = 9
IMAGE_OLD_HOURS = 4 * 24 + 3
IMAGE_NEW_TOOLS = dict(NEWEST, claude="2.1.340", codex="0.179.0", **{"npm:t3": "0.1.16"})
IMAGE_OLD_TOOLS = dict(NEWEST, claude="2.1.336", codex="0.177.3", gh="2.83.1", **{"npm:t3": "0.1.15",
                       "github:moyn-dev/sandcastle-incus": "0.94.0"})
# The oldest build, from before a build recorded its versions: an alias without a description.
IMAGE_OLDEST_HOURS = 9 * 24
FP_OLDEST = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
FP_NEW = "4e1c0a7d9b2f8e3a6c5d4b1a0f9e8d7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a2f10"
FP_OLD = "a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8"


def build_alias(hours_ago, now=None):
    at = (now or time.time()) - hours_ago * 3600
    return "kitchen-box-" + time.strftime("%Y%m%d-%H%M%S", time.gmtime(at)), at


def described(tools):
    return "kitchen-box-image tools=" + ",".join(f"{mise}@{v}" for mise, v in sorted(tools.items()))


# The Repository image of bench-org/kitchen (#576, part 4): two bakes, each with the versions its
# bake Machine had; the stand-in `sc` names the older one first, then the newer (<dir>/repo-phase).
REPOSITORY_ID = 4242
REPOSITORY_ALIAS = "kitchen-repo-bench-org-kitchen"
REPO_BAKES = [  # (hours ago, fingerprint, tools)
    (30, "c" * 64, dict(IMAGE_OLD_TOOLS)),
    (6, "d" * 64, dict(IMAGE_NEW_TOOLS)),
]


def repository_described(build, tools):
    return (f"kitchen-repo-image repository={REPOSITORY_ID} build={build} base={FP_NEW} setup={'1' * 64} "
            f"secrets={'2' * 64} siblings=- tools=" + ",".join(f"{m}@{v}" for m, v in sorted(tools.items())))


# A tool a Launch tried to move that stayed (#576, part 5): (machine, mise name, wanted, why, keeps).
FAILED_UPDATES = [
    ("ada-kitchen-102", "codex", NEWEST["codex"], "did not install: error: download failed (HTTP 502)", "0.174.0"),
]

WAITING_MODEL = {"slug": "gpt-6.3-astra", "name": "GPT-6.3 Astra", "min_version": NEWEST["codex"]}

# The state profile of each fleet Box, by machine. A Box not named here has no row: it never reported.
# (profile, hours since it reported). Stopped Boxes (fleet running False) reported hours ago.
PROFILES = {
    "ada-kitchen-101": ("current", 0.02),
    "ada-kitchen-102": ("codex_behind", 0.03),
    "ada-kitchen-103": ("no_herdr", 0.05),
    "ada-kitchen-104": ("waiting", 0.02),
    "ada-kitchen-105": ("t3_installed_newer", 0.04),
    "ada-kitchen-pr201": ("current", 0.03),
    "ada-kitchen-pr202": ("t3_keeps_old_codex", 0.06),
    # ada-kitchen-pr203: never reported
    "ada-api-11": ("waiting_installed", 0.02),
    "ada-api-12": ("stopped_old", 5),
    "ada-api-pr31": ("packs_behind", 0.05),
    "ada-api": ("current", 0.04),
    "ada-web-7": ("codex_behind", 0.03),
    "ada-web-pr21": ("current_no_agy", 0.02),
    "ada-docs": ("waiting", 0.07),
    "ada-docs-3": ("stopped_old", 27),
    "bob-kitchen-150": ("codex_behind", 0.03),
    "bob-kitchen-pr250": ("current", 0.04),
    # bob-api: never reported
    "bob-api-13": ("stopped_older", 8),
}


def state(profile, now=None):
    """The BoxState JSON object (kitchen/src/actions/box_changes/state.rs) of a profile."""
    now = now or time.time()
    tools = dict(NEWEST)
    agents = ["claude", "codex", "agy"]
    t3_running = NEWEST["npm:t3"]
    t3_agents = {}  # what the running T3 keeps, where it differs from the installed CLI
    plugin_new = {name: True for name in PLUGINS}
    set_commit = SET_HEAD
    waiting = []

    if profile == "codex_behind":
        tools["codex"] = "0.174.0"
        tools["claude"] = "2.1.338"
    elif profile == "t3_installed_newer":
        t3_running = "0.1.15"
    elif profile == "t3_keeps_old_codex":
        t3_agents["codex"] = "0.177.3"
    elif profile in ("waiting", "waiting_installed"):
        installed = "0.174.0" if profile == "waiting" else NEWEST["codex"]
        tools["codex"] = installed
        waiting = [{"provider": "codex", "version": "0.174.0",
                    "checked_at": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(now - 3 * 3600)),
                    "models": [dict(WAITING_MODEL)]}]
    elif profile == "packs_behind":
        plugin_new.update(pstack=False, ponytail=False)
        set_commit = SET_OLD
    elif profile == "current_no_agy":
        agents = ["claude", "codex"]
        del tools["github:google-antigravity/antigravity-cli"]
    elif profile in ("stopped_old", "stopped_older"):
        tools.update(IMAGE_NEW_TOOLS if profile == "stopped_old" else IMAGE_OLD_TOOLS)
        t3_running = tools["npm:t3"]
        plugin_new["pstack"] = False
        set_commit = SET_OLD
    elif profile == "no_herdr":
        # Launched before herdr was in the Box image, and before mattpocock-skills was a pack.
        del tools["aqua:herdrdev/herdr"]
        del plugin_new["mattpocock-skills"]
    elif profile != "current":
        raise ValueError(profile)

    version = lambda name: PLUGINS[name][2] if plugin_new.get(name) else PLUGINS[name][3]
    have = [n for n in PLUGINS if n in plugin_new]
    claude_plugins = {PLUGINS[n][0]: version(n) for n in have}
    codex_plugins = {PLUGINS[n][1]: version(n) for n in have}
    records = {f"agy-{n}": version(n) for n in have if "agy" in agents}
    for harness in agents:
        records[f"{harness}-tstack"] = set_commit
    if profile == "waiting_installed":
        t3_agents["codex"] = "0.174.0"  # installed now, but T3 started before and keeps the old one
    t3_agents = {"codex": tools["codex"], "claude": tools["claude"], **t3_agents}
    if "agy" in agents:
        t3_agents["github:google-antigravity/antigravity-cli"] = tools["github:google-antigravity/antigravity-cli"]
    return {
        "agents": agents,
        "tools": tools,
        "plugins": {"claude": claude_plugins, "codex": codex_plugins},
        "records": records,
        "sent": {},
        "launched": True,
        "setup": None,
        "skills": {},
        "changed": {},
        "t3_running": t3_running,
        "t3_agents": t3_agents,
        "packs": {},
        "waiting_models": waiting,
    }

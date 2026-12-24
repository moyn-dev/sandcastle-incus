"""What a relaunch would change on this Box, as the Box has it now, printed as one line `Box: <json>`.

The Kitchen sends this script on stdin, inside `t3.sh` at most every few minutes (`t3-attention`) and
alone before and after each Launch (`actions::box_changes`, #548). It only reads: it starts, installs
and writes nothing, and it prints no file's content but the repository's `kitchen-setup.toml`. Stdlib
only, and every part fails on its own: what it cannot read is left out, never the whole answer.

`kitchen_skills` in the environment names the Kitchen's own skills (`images/box/skills/`), space
separated, so a skill this Box was never sent is reported as absent.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

HOME = Path.home()
KITCHEN = HOME / ".kitchen-setup"
HARNESSES = ("claude", "codex", "agy")
MAX_FILES = 2000
MAX_SENT_SKILLS = 64
MAX_SETUP_BYTES = 64 * 1024
# The marker files box.sh writes beside a skill: not the skill's own content.
MARKERS = (".sc-skill-version", ".kitchen-skill")


def skills_dir(harness):
    if harness == "claude":
        return Path(os.environ.get("CLAUDE_CONFIG_DIR") or HOME / ".claude") / "skills"
    if harness == "codex":
        return Path(os.environ.get("CODEX_HOME") or HOME / ".codex") / "skills"
    return HOME / ".gemini" / "config" / "skills"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()[:16]


def hashes(root, skip=()):
    """Every regular file under root, by its path relative to root, without following links."""
    found = {}
    if not root.is_dir():
        return found
    for base, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if not d.startswith("."))
        for name in sorted(names):
            path = Path(base) / name
            if name in skip or path.is_symlink() or not path.is_file():
                continue
            found[path.relative_to(root).as_posix()] = digest(path)
            if len(found) >= MAX_FILES:
                return found
    return found


def skill_version(root, marker):
    """box.sh's skill_version: SHA-256 over each file but the marker, sorted by path, as path NUL size NUL bytes NUL."""
    paths = []
    for base, _, names in os.walk(root):
        for name in names:
            path = Path(base) / name
            if name != marker and path.is_file() and not path.is_symlink():
                paths.append(path.relative_to(root).as_posix())
    sha = hashlib.sha256()
    for rel in sorted(paths, key=lambda p: p.encode()):
        data = (root / rel).read_bytes()
        sha.update(rel.encode() + b"\0" + str(len(data)).encode() + b"\0" + data + b"\0")
    return sha.hexdigest()[:12]


def guarded(part):
    try:
        return part()
    except Exception:  # noqa: BLE001 - a part that fails is left out
        return None


def tools():
    out = subprocess.run(["mise", "current"], cwd=HOME, capture_output=True, text=True, timeout=10, check=True).stdout
    found = {}
    for line in out.splitlines():
        words = line.split()
        if len(words) >= 2:
            found[words[0]] = words[-1]
    return found


def plugins():
    found = {}
    installed = guarded(lambda: json.loads((HOME / ".claude/plugins/installed_plugins.json").read_text()))
    if isinstance(installed, dict) and isinstance(installed.get("plugins"), dict):
        found["claude"] = {
            pid: entries[0].get("version")
            for pid, entries in installed["plugins"].items()
            if isinstance(entries, list) and entries and isinstance(entries[0], dict)
        }
    cache = HOME / ".codex/plugins/cache"
    if cache.is_dir():
        codex = {}
        for market in sorted(cache.iterdir()):
            for plugin in sorted(market.iterdir()) if market.is_dir() else []:
                versions = [v.name for v in plugin.iterdir() if v.is_dir()] if plugin.is_dir() else []
                if versions:
                    codex[f"{market.name}/{plugin.name}"] = max(versions, key=version_key)
        found["codex"] = codex
    return found


def version_key(text):
    return [(0, int(part), "") if part.isdigit() else (1, 0, part) for part in text.replace("-", ".").split(".")]


def records():
    """~/.kitchen-setup/plugins: agy-<plugin> holds the version agy was last given, <harness>-<set> a skill set's commit."""
    found = {}
    folder = KITCHEN / "plugins"
    for path in sorted(folder.iterdir()) if folder.is_dir() else []:
        if path.is_file():
            lines = path.read_text(errors="replace").splitlines()
            found[path.name] = lines[0].strip() if lines else ""
    return found


def skills(names):
    found = {}
    for harness in HARNESSES:
        root = skills_dir(harness)
        copies = {}
        for name in names:
            folder = root / name
            if folder.is_dir():
                copies[name] = {"files": hashes(folder, MARKERS), "managed": (folder / ".sc-skill-version").is_file()}
        found[harness] = copies
    return found


def changed_skill_sets():
    """Each copy of a skill set's skill whose files changed after box.sh put them there: a Launch leaves it alone."""
    found = {}
    for harness in HARNESSES:
        changed = []
        root = skills_dir(harness)
        for marker in sorted(root.glob("*/.kitchen-skill")) if root.is_dir() else []:
            text = marker.read_text(errors="replace").splitlines()
            fields = dict(line.split("=", 1) for line in text if "=" in line and not line.startswith("#"))
            if fields.get("version") != skill_version(marker.parent, ".kitchen-skill"):
                changed.append({"set": fields.get("set", ""), "skill": marker.parent.name})
        found[harness] = changed
    return found


def t3_running():
    """The T3 that answers on the Box now: a Launch leaves a T3 that answers running, so it can be older than mise's."""
    import urllib.request

    origin = os.environ.get("kitchen_t3_origin", "http://127.0.0.1:3773")
    with urllib.request.urlopen(f"{origin}/.well-known/t3/environment", timeout=3) as answer:
        return json.loads(answer.read()).get("serverVersion")


# The agent CLIs T3 starts, by their mise name and the directory mise installs them in.
T3_AGENTS = {
    "codex": "codex",
    "claude": "claude",
    "github:google-antigravity/antigravity-cli": "github-google-antigravity-antigravity-cli",
}


def t3_server_pid(proc):
    """The T3 server under kitchen-t3.service: the first process below the unit's MainPID whose program is `t3`."""
    out = subprocess.run(
        ["systemctl", "--user", "show", "-p", "MainPID", "--value", "kitchen-t3.service"],
        capture_output=True, text=True, timeout=5, check=True,
    ).stdout.strip()
    queue = [out] if out.isdigit() and out != "0" else []
    seen = set()
    while queue:
        pid = queue.pop(0)
        if pid in seen:
            continue
        seen.add(pid)
        # with_docker's sudo is root's: its program is not ours to read, its children are.
        try:
            program = os.readlink(proc / pid / "exe")
        except OSError:
            program = ""
        if os.path.basename(program) == "t3":
            return pid
        for task in sorted((proc / pid / "task").glob("*/children")):
            queue.extend(task.read_text().split())
    return None


def t3_agents():
    """The agent CLIs the running T3 starts whatever mise names: each install dir of T3's PATH before mise's shims.

    A T3 started through its mise shim has them (`mise exec` puts them first); one `box.sh serve` started from its
    real paths has none, so its agents go through their shims. Only PATH is read from T3's environment, never kept
    or printed with anything else of it (PROXY_API_KEY is there too). `None` when no T3 server is found.
    """
    proc = Path(os.environ.get("kitchen_proc") or "/proc")
    pid = t3_server_pid(proc)
    if pid is None:
        return None
    path = next(
        (var[5:].decode(errors="replace") for var in (proc / pid / "environ").read_bytes().split(b"\0") if var.startswith(b"PATH=")),
        "",
    )
    data = Path(os.environ.get("MISE_DATA_DIR") or HOME / ".local/share/mise")
    installs = f"{data}/installs/"
    found = {}
    for entry in path.split(":"):
        if entry.rstrip("/") == f"{data}/shims":
            break
        if not entry.startswith(installs):
            continue
        parts = entry[len(installs):].split("/")
        for tool, folder in T3_AGENTS.items():
            if len(parts) >= 2 and parts[0] == folder and parts[1] and tool not in found:
                version = parts[1]
                # mise's aliases (latest, 0.174) are links to a version's directory: that version is what T3 keeps.
                link = f"{installs}{folder}/{version}"
                if os.path.islink(link):
                    version = os.path.basename(os.path.realpath(link))
                if re.fullmatch(r"\d+(\.\d+)+", version):
                    found[tool] = version
    return found


def setup():
    path = KITCHEN / "kitchen-setup.toml"
    if not path.is_file():
        return None
    data = path.read_bytes()[:MAX_SETUP_BYTES]
    return data.decode("utf-8", errors="replace")


def packs():
    """~/.kitchen-setup/packs.json: the packs turned on or off on this Box with `sc-skills`, only "on" and "off" kept."""
    choices = json.loads((KITCHEN / "packs.json").read_text())
    if not isinstance(choices, dict):
        return None
    return {str(pack): choice for pack, choice in choices.items() if choice in ("on", "off")}


# T3's provider caches (~/.t3/caches/<provider>.json): only these fields are kept, never `auth` or the rest.
MAX_PROVIDERS = 16
# T3's cache of a provider is under 100 kB; a file far past that is not read on every state read.
MAX_CACHE_BYTES = 4 * 1024 * 1024
MAX_WAITING = 64
MAX_TEXT = 200


def text(value):
    """A string cut to MAX_TEXT characters, or None for anything else."""
    return value[:MAX_TEXT] if isinstance(value, str) else None


def waiting_models():
    """The models T3 says wait for a newer agent CLI, per provider: `updateRequiredModels` of each cache file.

    A file without the key has none waiting. A file or an entry that cannot be read is left out alone.
    """
    folder = HOME / ".t3" / "caches"
    try:
        files = sorted(path for path in folder.iterdir() if path.suffix == ".json" and path.is_file())
    except OSError:
        return []
    found = []
    models_left = MAX_WAITING
    for path in files:
        if len(found) >= MAX_PROVIDERS:
            break
        size = guarded(lambda: path.stat().st_size)
        if size is None or size > MAX_CACHE_BYTES:
            continue
        cache = guarded(lambda: json.loads(path.read_text()))
        if not isinstance(cache, dict):
            continue
        models = []
        listed = cache.get("updateRequiredModels")
        for entry in listed if isinstance(listed, list) else []:
            if models_left <= 0:
                break
            if not isinstance(entry, dict):
                continue
            slug, name, needs = text(entry.get("slug")), text(entry.get("name")), text(entry.get("minVersion"))
            if slug is None or needs is None:
                continue
            models.append({"slug": slug, "name": name or slug, "min_version": needs})
            models_left -= 1
        found.append({
            "provider": path.stem[:MAX_TEXT],
            "version": text(cache.get("version")),
            "checked_at": text(cache.get("checkedAt")),
            "models": models,
        })
    return found


def main():
    sent = guarded(lambda: hashes(KITCHEN / "box")) or {}
    names = set(os.environ.get("kitchen_skills", "").split())
    # Skills an earlier Kitchen sent, so the preview can say they go. Capped: the Box writes them.
    sent_names = {path.split("/")[1] for path in sent if path.startswith("skills/") and path.count("/") >= 2}
    names |= set(sorted(sent_names)[:MAX_SENT_SKILLS])
    state = {
        "format": 1,
        "agents": [h for h in HARNESSES if shutil.which(h)],
        "tools": guarded(tools),
        "plugins": guarded(plugins) or {},
        "records": guarded(records) or {},
        "sent": sent,
        "launched": (KITCHEN / "box").is_dir(),
        "setup": guarded(setup),
        "skills": guarded(lambda: skills(sorted(names))) or {},
        "changed": guarded(changed_skill_sets) or {},
        "t3_running": guarded(t3_running),
        "t3_agents": guarded(t3_agents),
        "waiting_models": guarded(waiting_models) or [],
    }
    choices = guarded(packs)
    if choices is not None:
        state["packs"] = choices
    sys.stdout.write("Box: " + json.dumps(state, separators=(",", ":"), sort_keys=True) + "\n")


main()

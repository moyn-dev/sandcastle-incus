#!/usr/bin/env python3
"""A repo's kitchen-setup.toml. box.sh runs it on the Box, and a launcher may run it to read a repo's file before a
Launch; it writes no file of its own.

  kitchen.py plan <kitchen-setup.toml>                     the plan's lines: features, setup; the whole file is
                                                           checked, [image] too
  kitchen.py image <kitchen-setup.toml>                    [image] alone, as a default branch's file decides it: one
                                                           line of JSON, null without [image]; no other table is read
  kitchen.py secrets <kitchen-setup.toml>                  a line NAME<TAB>required|optional<TAB>description per secret
  kitchen.py features <kitchen-setup.toml>                 one line per feature: <name> <required|optional>
  kitchen.py box <kitchen-setup.toml>                      on the box: shell assignments for box.sh
  kitchen.py plugins <plugins.toml> <kitchen-setup.toml> [<packs.json>]
                                                           on the box: the plugins to install, a TAB-separated line each:
                                                           name, plugin@marketplace, repository, pin, tag prefix, agy
                                                           source, Codex marketplace ("local" or "-" for git); "-" for
                                                           what a plugin has none of
  kitchen.py skills <plugins.toml> <kitchen-setup.toml> [<packs.json>]
                                                           on the box: the skill sets to copy, a TAB-separated line
                                                           each: name, repository, branch, pinned commit
  kitchen.py packs <plugins.toml> <kitchen-setup.toml> <packs.json>
                                                           on the box: every entry of plugins.toml, a TAB-separated
                                                           line each: name, on|off, why (default, kitchen-setup.toml or
                                                           this Box), plugin@marketplace ("-" for a set of skills)

<packs.json> is ~/.kitchen-setup/packs.json, which sc-skills writes: {"<name>": "on" | "off"}, the entries someone
turned on or off on this Box. A choice wins over [agents] plugins; an entry without one follows it. A name plugins.toml
does not have, a value that is not on or off, and a file that is not such a JSON object are a warning on stderr each
and no choice. A missing or empty file is no choice.

Every other command reads the file as a branch's setup: [image] is skipped there, whatever it holds, because only
the default branch's file selects an image. A missing <kitchen-setup.toml> path is read as an empty file. A table or
key not described below is left out, with one warning line on stderr that names it, so a file written for a newer
Kitchen still works here; the warnings come in the file's order, and the output on stdout is what it would be
without them. [env] and [setup] run, which are gone, and every value of a known key that is not of its kind, are
refused.

kitchen-setup.toml, in the repo; it names what the repo needs, never a value or where one is kept:

  [features]
  nesting = "required"            # or "optional"; security.nesting=true on the box
  kvm = "optional"                # VMs on the box: /dev/kvm, which every box has, and vsock and vhost-net
  [setup]                         # on the box, after mise install and before the repo's mise task setup
  apt = ["incus"]
  [secrets.TAILSCALE_AUTH_KEY]
  description = "reusable, pre-authorized"
  required = true
  [agents]                        # which of box/plugins.toml's entries the box has: pstack, mattpocock-skills,
                                  # ponytail, tstack
  plugins = ["pstack"]            # a list of names; [] is none; without the key, all of them
  [github]                        # other repositories of the same owner that the box's token is asked to reach
  repositories = ["studio"]       # names without the owner, at most 16; each only where the launcher may use it
  packages = "read"               # or "none"; without it the token reads the owner's container packages (GHCR)
                                  # when the Kitchen's App may, and "read" stops a launch where it may not
  [[github.grants]]               # read from the default branch: what a box may ask the Kitchen for beside its
  repository = "studio-next"      # token; a name in the box repo's owner, or "owner/name"; at most 16 grants
  permissions = ["workflows:write"]  # name:level from GRANTABLE below; what one implies is added
  [image]                         # read from the default branch only: the Dockerfile a fresh box is built from
  dockerfile = ".kitchen/Dockerfile"  # from the repository's root
  files = ["packages.txt"]        # build files beside it, from the Dockerfile's directory; without it, none

A secret names no value and no store. The Kitchen keeps the values a repo admin entered and sends them to the Box at
a Launch, which keeps them in ~/.kitchen-setup/env, outside the clone.
"""
import json
import os
import re
import shlex
import sys

try:
    import tomllib
except ImportError:
    sys.exit("kitchen.py: needs Python 3.11 or later, for tomllib")

NAME = re.compile(r"^[A-Z_][A-Z0-9_]*$")
PACKAGE = re.compile(r"^[a-z0-9][a-z0-9.+-]*$")
SIBLING = re.compile(r"[A-Za-z0-9._-]{1,100}")
BARE = re.compile(r"[A-Za-z0-9_-]+")
TOP = ("features", "setup", "secrets", "github", "agents", "image")
PLUGIN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
REPOSITORY = re.compile(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$")
PLUGIN_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*@[A-Za-z0-9][A-Za-z0-9._-]*$")
VERSION = re.compile(r"^[0-9][0-9A-Za-z.+-]*$")
TAG_PREFIX = re.compile(r"^[A-Za-z0-9._-]*$")
AGY_SOURCE = re.compile(r"^(git|npm:[A-Za-z0-9][A-Za-z0-9._-]*)$")
CODEX_SOURCE = re.compile(r"^local$")
PLUGIN_KEYS = ("marketplace", "version", "plugin", "tag_prefix", "agy", "codex")
SKILLS_KEYS = ("skills", "branch", "commit")
BRANCH = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._/-]*$")
COMMIT = re.compile(r"^[0-9a-f]{40}$")
MAX_SIBLINGS = 16
MAX_GRANTS = 16
GRANTS = "[[github.grants]]"
GRANTABLE = {
    "contents": (("read", "write"), ()),
    "pull_requests": (("read", "write"), ()),
    "issues": (("read", "write"), ()),
    "workflows": (("write",), (("contents", "write"),)),
    "actions": (("read", "write"), ()),
    "checks": (("read", "write"), ()),
    "statuses": (("read", "write"), ()),
}
FEATURES = ("nesting", "kvm")
# What a Launch hands every box itself; a repo may not ask for these. The Kitchen refuses them too
# (kitchen/src/actions/launch/kitchen_setup.rs).
RESERVED = ("PROXY_API_KEY", "GH_TOKEN", "GH_TOKEN_EXPIRES_AT", "OP_SERVICE_ACCOUNT_TOKEN", "GH_HOST",
            "GH_ENTERPRISE_TOKEN", "GH_GIT_NAME", "GH_GIT_EMAIL", "GH_PUSH", "GH_FORK", "GH_FORK_FIRST",
            "GH_APP_INSTALL_URL", "GHCR_PULL_USER", "GHCR_PULL_TOKEN", "KITCHEN_JOT_TOKEN", "KITCHEN_GIT_CACHE",
            "KITCHEN_READ_SECRET", "KITCHEN_READ_URL")
RESERVED_PREFIXES = ("GH_REFRESH_", "GH_RENEWAL_")


def die(message: str) -> None:
    sys.exit(f"kitchen.py: {message}")


def load(path: str, what: str) -> dict:
    if not os.path.exists(path):
        return {}
    try:
        with open(path, "rb") as f:
            return tomllib.load(f)
    except tomllib.TOMLDecodeError as e:
        die(f"{what} {path} is not TOML: {e}")


def warn(name: str) -> str:
    return f"{name} is unknown to this version and left out"


def shown_key(key: str) -> str:
    """A key as a warning names it: bare when TOML would take it bare, else quoted as a TOML basic string with \\",
    \\\\ and every character outside printable ASCII escaped. The Kitchen's reader shows it alike."""
    if BARE.fullmatch(key):
        return key
    escaped = "".join(
        "\\" + c if c in '"\\' else c if " " <= c <= "~" else f"\\u{ord(c):04X}" if ord(c) <= 0xFFFF
        else f"\\U{ord(c):08X}" for c in key)
    return f'"{escaped}"'


def unknown(table: dict, keys: tuple, where: str) -> list:
    """The keys of table outside keys, in the file's order, as warnings."""
    return [warn(f"{where} {shown_key(key)}") for key in table if key not in keys]



def is_name(name: str) -> bool:
    return bool(SIBLING.fullmatch(name)) and name not in (".", "..")


def is_target(repository) -> bool:
    return isinstance(repository, str) and all(is_name(part) for part in repository.split("/", 1))


def permission(word: str) -> tuple:
    name, colon, level = word.partition(":")
    if not colon:
        return None, f"{word!r} is not name:level, such as workflows:write"
    if name not in GRANTABLE:
        return None, f"{word!r} names no permission a grant may give, which are {', '.join(GRANTABLE)}"
    if level not in GRANTABLE[name][0]:
        return None, f"{word!r} is not a level of {name}, which may be {' or '.join(GRANTABLE[name][0])}"
    return (name, level), None


def with_implied(permissions: dict) -> dict:
    held = dict(permissions)
    for name in permissions:
        for implied, level in GRANTABLE[name][1]:
            if implied not in held or level == "write":
                held[implied] = level
    return {name: held[name] for name in GRANTABLE if name in held}


def grants(github: dict) -> tuple:
    listed = github.get("grants", [])
    if not isinstance(listed, list) or not all(isinstance(entry, dict) for entry in listed):
        die(f"{GRANTS} must be an array of tables, each with repository and permissions")
    found, left_out, seen = [], [], set()
    for entry in listed:
        left_out += unknown(entry, ("repository", "permissions"), GRANTS)
        if "repository" not in entry:
            die(f'{GRANTS} needs repository = "…"')
        repository = entry["repository"]
        if not is_target(repository):
            die(f"{GRANTS} repository must be a repository name, or owner/name, got {repository!r}")
        if repository.lower() in seen:
            die(f"{GRANTS} names {repository} twice")
        seen.add(repository.lower())
        if "permissions" not in entry:
            die(f'{GRANTS} {repository} needs permissions = ["name:level", …]')
        words = entry["permissions"]
        if not isinstance(words, list) or not words or not all(isinstance(word, str) for word in words):
            die(f"{GRANTS} {repository}: permissions must be a non-empty list of name:level, got {words!r}")
        permissions = {}
        for word in words:
            parsed, refusal = permission(word)
            if refusal:
                die(f"{GRANTS} {repository}: {refusal}")
            if parsed[0] in permissions:
                die(f"{GRANTS} {repository}: {parsed[0]} is named twice")
            permissions[parsed[0]] = parsed[1]
        found.append((repository, permissions))
    if len(found) > MAX_GRANTS:
        die(f"{GRANTS} has {len(found)} entries; at most {MAX_GRANTS} are allowed")
    return found, left_out


def table(k: dict, key: str, where: str) -> dict:
    value = k.get(key, {})
    if not isinstance(value, dict):
        die(f"{where} must be a table")
    return value


def path_fault(path: str):
    """Why a path of [image] is refused, checked in this order by both readers, or None. The Kitchen's reader
    (kitchen/src/actions/launch/kitchen_setup.rs) has the same checks."""
    parts = path.split("/")
    for fault, found in (
            ("is empty", lambda: not path),
            ("has a control character", lambda: any(ord(c) < 0x20 or 0x7F <= ord(c) <= 0x9F for c in path)),
            ("has a backslash", lambda: "\\" in path),
            ("is absolute", lambda: path.startswith("/")),
            ("ends with /, which names a directory", lambda: path.endswith("/")),
            ("names a drive or a URL", lambda: ":" in parts[0]),
            ("has an empty component", lambda: "" in parts),
            ("has a . or .. component", lambda: "." in parts or ".." in parts),
            ("has a .git component", lambda: any(p.isascii() and p.lower() == ".git" for p in parts)),
            ("has a glob character", lambda: any(c in path for c in "*?[]"))):
        if found():
            return fault
    return None


def image(k: dict) -> tuple:
    """[image], checked, as the one shape both readers print: None without it."""
    if "image" not in k:
        return None, []
    asked = table(k, "image", "[image]")
    left_out = unknown(asked, ("dockerfile", "files"), "[image]")
    if "dockerfile" not in asked:
        die('[image] needs dockerfile = "…"')
    dockerfile = asked["dockerfile"]
    if not isinstance(dockerfile, str) or not dockerfile:
        die(f"[image] dockerfile must be a path relative to the repository root, got {dockerfile!r}")
    fault = path_fault(dockerfile)
    if fault:
        die(f"[image] dockerfile {shown_key(dockerfile)} {fault}")
    context, _, recipe = dockerfile.rpartition("/")
    paths = asked.get("files", [])
    if not isinstance(paths, list) or not all(isinstance(path, str) for path in paths):
        die(f"[image] files must be a list of paths relative to the Dockerfile's directory, got {paths!r}")
    files = []
    for path in paths:
        fault = path_fault(path)
        if fault:
            die(f"[image] files {shown_key(path)} {fault}")
        if path == recipe:
            die(f"[image] files names {shown_key(path)}, the Dockerfile itself, which is always sent")
        if any(file["path"] == path for file in files):
            die(f"[image] files names {shown_key(path)} twice")
        files.append({"path": path, "repository_path": f"{context}/{path}" if context else path})
    return {"dockerfile": dockerfile, "context": context, "files": files}, left_out


def kitchen(path: str, full: bool = False) -> dict:
    """kitchen-setup.toml, checked: every known key's value of its kind. What it does not know is left out, with the
    warnings in "left_out". [image] is read only when full; else it is skipped, as a branch's setup skips it."""
    k = load(path, "kitchen-setup.toml")
    if "env" in k:
        die("[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there")
    within = {}
    features = table(k, "features", "[features]")
    within["features"] = unknown(features, FEATURES, "[features]")
    features = {name: need for name, need in features.items() if name in FEATURES}
    for name, need in features.items():
        if need not in ("required", "optional"):
            die(f"[features] {name} must be \"required\" or \"optional\", got {need!r}")
    setup = table(k, "setup", "[setup]")
    if "run" in setup:
        die("[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there")
    within["setup"] = unknown(setup, ("apt",), "[setup]")
    apt = setup.get("apt", [])
    if not isinstance(apt, list) or not all(isinstance(p, str) and PACKAGE.fullmatch(p) for p in apt):
        die(f"[setup] apt must be a list of Debian package names, got {apt!r}")
    secrets = table(k, "secrets", "[secrets]")
    within["secrets"] = []
    for name, hint in secrets.items():
        if not NAME.fullmatch(name):
            die(f"[secrets] {name} is not a variable name: upper case letters, digits and _")
        if name in RESERVED or name.startswith(RESERVED_PREFIXES):
            die(f"[secrets] {name} is the Kitchen's own; a repository may not ask for it")
        if not isinstance(hint, dict):
            die(f"[secrets.{name}] must be a table with description and required")
        within["secrets"] += unknown(hint, ("description", "required"), f"[secrets.{name}]")
        if not isinstance(hint.get("description"), str) or not hint["description"].strip():
            die(f'[secrets.{name}] needs description = "…"')
        if not isinstance(hint.get("required"), bool):
            die(f"[secrets.{name}] needs required = true or false")
    github = table(k, "github", "[github]")
    siblings = github.get("repositories", [])
    if not isinstance(siblings, list) or not all(isinstance(name, str) and is_name(name) for name in siblings):
        die("[github] repositories must be a list of repository names in the Kitchen's organization, without the "
            f"owner, got {siblings!r}")
    seen = set()
    for name in siblings:
        if name.lower() in seen:
            die(f"[github] repositories names {name} twice")
        seen.add(name.lower())
    if len(siblings) > MAX_SIBLINGS:
        die(f"[github] repositories has {len(siblings)} names; at most {MAX_SIBLINGS} are allowed")
    packages = github.get("packages", "")
    if "packages" in github and packages not in ("read", "none"):
        die(f"[github] packages must be \"read\" or \"none\", got {packages!r}")
    approved, in_grants = grants(github)
    within["github"] = []
    for key in github:
        if key == "grants":
            within["github"] += in_grants
        elif key not in ("repositories", "packages"):
            within["github"].append(warn(f"[github] {shown_key(key)}"))
    agents = table(k, "agents", "[agents]")
    within["agents"] = unknown(agents, ("plugins",), "[agents]")
    wanted = agents.get("plugins")
    if "plugins" in agents and (
            not isinstance(wanted, list) or not all(isinstance(n, str) and PLUGIN.fullmatch(n) for n in wanted)):
        die(f"[agents] plugins must be a list of plugin names, got {wanted!r}")
    wanted_image, within["image"] = image(k) if full else (None, [])
    left_out = []
    for key, value in k.items():
        if key in TOP:
            left_out += within[key]
        else:
            left_out.append(warn(f"[{shown_key(key)}]" if isinstance(value, dict) else shown_key(key)))
    return {"features": features, "apt": apt, "secrets": secrets, "siblings": siblings, "packages": packages,
            "plugins": wanted, "grants": approved, "image": wanted_image, "left_out": left_out}



def plan(k: dict) -> None:
    for name, need in k["features"].items():
        print(f"    {name:<10} {need}: " + {
            "nesting": "step 1 sets security.nesting=true on the box, stopped, if that was off",
            "kvm": "every box has /dev/kvm; step 1 adds /dev/vsock, /dev/vhost-vsock and /dev/vhost-net for VMs\n"
                   "               inside the box, unless it has them; step 4 checks /dev/kvm and /dev/vsock",
        }[name])
    if k["apt"]:
        print(f"    setup      in step 4, after mise install: apt {' '.join(k['apt'])}")
    if k["siblings"]:
        print(f"    github     the box's token also reaches, where its launcher may: {', '.join(k['siblings'])}")
    for repository, permissions in k["grants"]:
        words = " ".join(f"{name}:{level}" for name, level in with_implied(permissions).items())
        print(f"    grant      a box may ask for {repository}: {words}")
    if k["plugins"] is not None:
        print(f"    agents     plugins: {' '.join(k['plugins']) or 'none'}")
    if k["image"] is not None:
        print(f"    image      from the default branch only: {json.dumps(k['image'], ensure_ascii=False)}")
    print("    packages   " + {
        "": "default: the box's token reads the owner's container packages when the Kitchen's App may",
        "read": "read: the box's token reads the owner's container packages; the launch stops where the App may not",
        "none": "none: the box's token reads no container packages",
    }[k["packages"]])


def secrets(k: dict) -> None:
    for name, hint in k["secrets"].items():
        # The description is printed on the launching person's terminal: one line, nothing that moves a cursor.
        text = " ".join("".join(c if c.isprintable() else " " for c in hint["description"]).split())
        print(name, "required" if hint["required"] else "optional", text, sep="\t")


def box(k: dict) -> None:
    assignments = {
        "nesting": k["features"].get("nesting", ""),
        "kvm": k["features"].get("kvm", ""),
        "packages": " ".join(k["apt"]),
        "secrets": " ".join(k["secrets"]),
        "agents_ask": "" if k["plugins"] is None else "1",
        "agents_plugins": " ".join(k["plugins"] or []),
    }
    for key, v in assignments.items():
        print(f"{key}={shlex.quote(v)}")


def check(path: str, name: str, entry: dict, checks: tuple, optional: tuple) -> None:
    for key, pattern, what in checks:
        value = entry.get(key, "" if key in optional else None)
        if not isinstance(value, str) or not (pattern.fullmatch(value) or (key in optional and value == "")):
            die(f"{path}: [{name}] {key} must be {what}, got {value!r}")


def registry(path: str) -> dict:
    """box/plugins.toml, checked: a table per entry, in the file's order. An entry with skills is a set of skills to
    copy; any other is a plugin of a marketplace."""
    entries = load(path, "plugins.toml")
    for name, entry in entries.items():
        if not PLUGIN.fullmatch(name) or not isinstance(entry, dict):
            die(f"{path}: [{name}] is not a plugin table")
        keys, kind = (SKILLS_KEYS, "set of skills") if "skills" in entry else (PLUGIN_KEYS, "plugin")
        for key in entry:
            if key not in keys:
                die(f"{path}: [{name}] {shown_key(key)} is not a key of a {kind}")
        if "skills" in entry:
            check(path, name, entry, (("skills", REPOSITORY, "an owner/repo of GitHub"),
                                      ("branch", BRANCH, "a branch name"),
                                      ("commit", COMMIT, "a commit's 40 hex digits")), ())
        else:
            check(path, name, entry, (("marketplace", REPOSITORY, "an owner/repo of GitHub"),
                                      ("version", VERSION, "a version"), ("plugin", PLUGIN_ID, "plugin@marketplace"),
                                      ("tag_prefix", TAG_PREFIX, "the text before a version in a tag"),
                                      ("agy", AGY_SOURCE, '"git" or "npm:<package>"'),
                                      ("codex", CODEX_SOURCE, '"local"')), ("tag_prefix", "agy", "codex"))
    return entries


def choices(path: str, entries: dict) -> dict:
    """packs.json: the entries turned on or off on this box, {name: "on" | "off"}. What is wrong in it is a warning and
    no choice, never a failure: the box then has what the repository asks for."""
    if not path or not os.path.exists(path):
        return {}
    try:
        with open(path, encoding="utf-8") as f:
            text = f.read()
        found = json.loads(text) if text.strip() else {}
    except (OSError, ValueError) as e:
        print(f"kitchen.py: {path} could not be read, so no pack is turned on or off on this box: {e}", file=sys.stderr)
        return {}
    if not isinstance(found, dict):
        print(f"kitchen.py: {path} is not a JSON object, so no pack is turned on or off on this box", file=sys.stderr)
        return {}
    chosen = {}
    for name, choice in found.items():
        if name not in entries:
            print(f"kitchen.py: {path} names {shown_key(name)}, which plugins.toml does not have", file=sys.stderr)
        elif choice not in ("on", "off"):
            print(f"kitchen.py: {path}: {name} must be \"on\" or \"off\", got {choice!r}", file=sys.stderr)
        else:
            chosen[name] = choice
    return chosen


def packs(registry_path: str, k: dict, packs_path: str = "") -> list:
    """Every entry of the registry: (name, entry, on, why). why is "this Box" for a choice in packs.json, else
    "kitchen-setup.toml" when [agents] plugins names the entries, else "default"."""
    entries = registry(registry_path)
    names = k["plugins"]
    for name in names or []:
        if name not in entries:
            print(f"kitchen.py: [agents] plugins names {name}, which {registry_path} does not have", file=sys.stderr)
    chosen = choices(packs_path, entries)
    found = []
    for name, entry in entries.items():
        if name in chosen:
            found.append((name, entry, chosen[name] == "on", "this Box"))
        elif names is not None:
            found.append((name, entry, name in names, "kitchen-setup.toml"))
        else:
            found.append((name, entry, True, "default"))
    return found


def wanted(registry_path: str, k: dict, packs_path: str = "") -> list:
    """The registry's entries the box has: all of them, or the ones [agents] plugins names, then each choice of
    packs.json."""
    return [(name, entry) for name, entry, on, _ in packs(registry_path, k, packs_path) if on]


def plugins(registry_path: str, k: dict, packs_path: str = "") -> None:
    for name, entry in wanted(registry_path, k, packs_path):
        if "skills" not in entry:
            print(name, entry["plugin"], entry["marketplace"], entry["version"], entry.get("tag_prefix") or "-",
                  entry.get("agy") or "-", entry.get("codex") or "-", sep="\t")


def skills(registry_path: str, k: dict, packs_path: str = "") -> None:
    for name, entry in wanted(registry_path, k, packs_path):
        if "skills" in entry:
            print(name, entry["skills"], entry["branch"], entry["commit"], sep="\t")


def main(argv: list) -> None:
    command, args = (argv[0], argv[1:]) if argv else ("", [])
    arity = {"plan": (1,), "image": (1,), "secrets": (1,), "features": (1,), "box": (1,), "plugins": (2, 3),
             "skills": (2, 3), "packs": (3,)}
    if len(args) not in arity.get(command, ()):
        die(f"usage: see {__file__}")
    if command == "image":
        found, left_out = image(load(args[0], "kitchen-setup.toml"))
        for warning in left_out:
            print(f"kitchen.py: {warning}", file=sys.stderr)
        print(json.dumps(found, ensure_ascii=False))
        return
    k = kitchen(args[1] if command in ("plugins", "skills", "packs") else args[0], full=command == "plan")
    for warning in k["left_out"]:
        print(f"kitchen.py: {warning}", file=sys.stderr)
    if command == "plugins":
        plugins(args[0], k, args[2] if len(args) > 2 else "")
    elif command == "skills":
        skills(args[0], k, args[2] if len(args) > 2 else "")
    elif command == "packs":
        for name, entry, on, why in packs(args[0], k, args[2]):
            print(name, "on" if on else "off", why, entry.get("plugin", "-"), sep="\t")
    elif command == "secrets":
        secrets(k)
    elif command == "features":
        for name, need in k["features"].items():
            print(name, need)
    elif command == "box":
        box(k)
    else:
        plan(k)


if __name__ == "__main__":
    main(sys.argv[1:])

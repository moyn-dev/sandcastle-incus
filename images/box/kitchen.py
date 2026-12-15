#!/usr/bin/env python3
"""A repo's kitchen-setup.toml. box.sh runs it on the Box, and a launcher may run it to read a repo's file before a
Launch; it writes no file of its own.

  kitchen.py plan <kitchen-setup.toml>                     the plan's lines: features, setup
  kitchen.py secrets <kitchen-setup.toml>                  a line NAME<TAB>required|optional<TAB>description per secret
  kitchen.py features <kitchen-setup.toml>                 one line per feature: <name> <required|optional>
  kitchen.py box <kitchen-setup.toml>                      on the box: shell assignments for box.sh
  kitchen.py plugins <plugins.toml> <kitchen-setup.toml>   on the box: the plugins to install, a TAB-separated line each:
                                                           name, plugin@marketplace, repository, pin, tag prefix, agy
                                                           source; "-" for what a plugin has none of

A missing <kitchen-setup.toml> path is read as an empty file. A table or key not described below is left out, with
one warning line on stderr that names it, so a file written for a newer Kitchen still works here; the warnings come
in the file's order, and the output on stdout is what it would be without them. [env] and [setup] run, which are
gone, and every value of a known key that is not of its kind, are refused.

kitchen-setup.toml, in the repo; it names what the repo needs, never a value or where one is kept:

  [features]
  nesting = "required"            # or "optional"; security.nesting=true on the box
  kvm = "optional"                # VMs on the box: /dev/kvm, which every box has, and vsock and vhost-net
  [setup]                         # on the box, after mise install and before the repo's mise task setup
  apt = ["incus"]
  [secrets.TAILSCALE_AUTH_KEY]
  description = "reusable, pre-authorized"
  required = true
  [agents]                        # which of box/plugins.toml's plugins the box has: pstack, mattpocock-skills
  plugins = ["pstack"]            # a list of names; [] is none; without the key, all of them
  [github]                        # other repositories of the same owner that the box's token is asked to reach
  repositories = ["studio"]       # names without the owner, at most 16; each only where the launcher may use it
  packages = "read"               # or "none"; without it the token reads the owner's container packages (GHCR)
                                  # when the Kitchen's App may, and "read" stops a launch where it may not

A secret names no value and no store. The Kitchen keeps the values a repo admin entered and sends them to the Box at
a Launch, which keeps them in ~/.kitchen-setup/env, outside the clone.
"""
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
TOP = ("features", "setup", "secrets", "github", "agents")
PLUGIN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
REPOSITORY = re.compile(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$")
PLUGIN_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*@[A-Za-z0-9][A-Za-z0-9._-]*$")
VERSION = re.compile(r"^[0-9][0-9A-Za-z.+-]*$")
TAG_PREFIX = re.compile(r"^[A-Za-z0-9._-]*$")
AGY_SOURCE = re.compile(r"^(git|npm:[A-Za-z0-9][A-Za-z0-9._-]*)$")
PLUGIN_KEYS = ("marketplace", "version", "plugin", "tag_prefix", "agy")
MAX_SIBLINGS = 16
FEATURES = ("nesting", "kvm")
# What a Launch hands every box itself; a repo may not ask for these. The Kitchen refuses them too
# (kitchen/src/actions/launch/kitchen_setup.rs).
RESERVED = ("PROXY_API_KEY", "GH_TOKEN", "GH_TOKEN_EXPIRES_AT", "OP_SERVICE_ACCOUNT_TOKEN", "GH_HOST",
            "GH_ENTERPRISE_TOKEN", "GH_GIT_NAME", "GH_GIT_EMAIL", "GHCR_PULL_USER", "GHCR_PULL_TOKEN",
            "KITCHEN_JOT_TOKEN", "KITCHEN_GIT_CACHE")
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



def table(k: dict, key: str, where: str) -> dict:
    value = k.get(key, {})
    if not isinstance(value, dict):
        die(f"{where} must be a table")
    return value


def kitchen(path: str) -> dict:
    """kitchen-setup.toml, checked: every known key's value of its kind. What it does not know is left out, with the
    warnings in "left_out"."""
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
    within["github"] = unknown(github, ("repositories", "packages"), "[github]")
    siblings = github.get("repositories", [])
    if not isinstance(siblings, list) or not all(
            isinstance(name, str) and SIBLING.fullmatch(name) and name not in (".", "..") for name in siblings):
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
    agents = table(k, "agents", "[agents]")
    within["agents"] = unknown(agents, ("plugins",), "[agents]")
    wanted = agents.get("plugins")
    if "plugins" in agents and (
            not isinstance(wanted, list) or not all(isinstance(n, str) and PLUGIN.fullmatch(n) for n in wanted)):
        die(f"[agents] plugins must be a list of plugin names, got {wanted!r}")
    left_out = []
    for key, value in k.items():
        if key in TOP:
            left_out += within[key]
        else:
            left_out.append(warn(f"[{shown_key(key)}]" if isinstance(value, dict) else shown_key(key)))
    return {"features": features, "apt": apt, "secrets": secrets, "siblings": siblings, "packages": packages,
            "plugins": wanted, "left_out": left_out}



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
    if k["plugins"] is not None:
        print(f"    agents     plugins: {' '.join(k['plugins']) or 'none'}")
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


def registry(path: str) -> dict:
    """box/plugins.toml, checked: a table per plugin, in the file's order."""
    plugins = load(path, "plugins.toml")
    for name, entry in plugins.items():
        if not PLUGIN.fullmatch(name) or not isinstance(entry, dict):
            die(f"{path}: [{name}] is not a plugin table")
        for key in entry:
            if key not in PLUGIN_KEYS:
                die(f"{path}: [{name}] {shown_key(key)} is not a key of a plugin")
        optional = ("tag_prefix", "agy")
        checks = (("marketplace", REPOSITORY, "an owner/repo of GitHub"), ("version", VERSION, "a version"),
                  ("plugin", PLUGIN_ID, "plugin@marketplace"),
                  ("tag_prefix", TAG_PREFIX, "the text before a version in a tag"),
                  ("agy", AGY_SOURCE, '"git" or "npm:<package>"'))
        for key, pattern, what in checks:
            value = entry.get(key, "" if key in optional else None)
            if not isinstance(value, str) or not (pattern.fullmatch(value) or (key in optional and value == "")):
                die(f"{path}: [{name}] {key} must be {what}, got {value!r}")
    return plugins


def plugins(registry_path: str, k: dict) -> None:
    """The plugins the box has: all of the registry, or the ones [agents] plugins names."""
    entries = registry(registry_path)
    wanted = k["plugins"]
    for name in wanted or []:
        if name not in entries:
            print(f"kitchen.py: [agents] plugins names {name}, which {registry_path} does not have", file=sys.stderr)
    for name, entry in entries.items():
        if wanted is None or name in wanted:
            print(name, entry["plugin"], entry["marketplace"], entry["version"], entry.get("tag_prefix") or "-",
                  entry.get("agy") or "-", sep="\t")


def main(argv: list) -> None:
    command, args = (argv[0], argv[1:]) if argv else ("", [])
    arity = {"plan": 1, "secrets": 1, "features": 1, "box": 1, "plugins": 2}
    if arity.get(command) != len(args):
        die(f"usage: see {__file__}")
    k = kitchen(args[-1])
    for warning in k["left_out"]:
        print(f"kitchen.py: {warning}", file=sys.stderr)
    if command == "plugins":
        plugins(args[0], k)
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

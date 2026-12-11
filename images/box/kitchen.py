#!/usr/bin/env python3
"""A repo's kitchen-setup.toml. box.sh runs it on the Box, and a launcher may run it to read a repo's file before a
Launch; it writes no file of its own.

  kitchen.py plan <kitchen-setup.toml>                     the plan's lines: features, setup
  kitchen.py secrets <kitchen-setup.toml>                  a line NAME<TAB>required|optional<TAB>description per secret
  kitchen.py features <kitchen-setup.toml>                 one line per feature: <name> <required|optional>
  kitchen.py box <kitchen-setup.toml>                      on the box: shell assignments for box.sh

A missing <kitchen-setup.toml> path is read as an empty file. Anything not described below is refused.

kitchen-setup.toml, in the repo; it names what the repo needs, never a value or where one is kept:

  [features]
  nesting = "required"            # or "optional"; security.nesting=true on the box
  kvm = "optional"                # VMs on the box: /dev/kvm, which every box has, and vsock and vhost-net
  [setup]                         # on the box, after mise install and before the repo's mise task setup
  apt = ["incus"]
  [secrets.TAILSCALE_AUTH_KEY]
  description = "reusable, pre-authorized"
  required = true
  [github]                        # other repositories of the same owner that the box's token is asked to reach
  repositories = ["studio"]       # names without the owner, at most 16; each only where the launcher may use it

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
MAX_SIBLINGS = 16
FEATURES = ("nesting", "kvm")
# What a Launch hands every box itself; a repo may not ask for these. The Kitchen refuses them too
# (kitchen/src/actions/launch/kitchen_setup.rs).
RESERVED = ("PROXY_API_KEY", "GH_TOKEN", "GH_TOKEN_EXPIRES_AT", "OP_SERVICE_ACCOUNT_TOKEN", "GH_HOST",
            "GH_ENTERPRISE_TOKEN", "GH_GIT_NAME", "GH_GIT_EMAIL")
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


def only(table: dict, keys: tuple, where: str) -> None:
    extra = sorted(set(table) - set(keys))
    if extra:
        die(f"{where} has {', '.join(extra)}; it knows only {', '.join(keys)}")




def table(k: dict, key: str, where: str) -> dict:
    value = k.get(key, {})
    if not isinstance(value, dict):
        die(f"{where} must be a table")
    return value


def kitchen(path: str) -> dict:
    """kitchen-setup.toml, checked: every key known, every value of its kind."""
    k = load(path, "kitchen-setup.toml")
    if "env" in k:
        die("[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there")
    only(k, ("features", "setup", "secrets", "github"), "kitchen-setup.toml")
    features = table(k, "features", "[features]")
    only(features, FEATURES, "[features]")
    for name, need in features.items():
        if need not in ("required", "optional"):
            die(f"[features] {name} must be \"required\" or \"optional\", got {need!r}")
    setup = table(k, "setup", "[setup]")
    if "run" in setup:
        die("[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there")
    only(setup, ("apt",), "[setup]")
    apt = setup.get("apt", [])
    if not isinstance(apt, list) or not all(isinstance(p, str) and PACKAGE.fullmatch(p) for p in apt):
        die(f"[setup] apt must be a list of Debian package names, got {apt!r}")
    secrets = table(k, "secrets", "[secrets]")
    for name, hint in secrets.items():
        if not NAME.fullmatch(name):
            die(f"[secrets] {name} is not a variable name: upper case letters, digits and _")
        if name in RESERVED or name.startswith(RESERVED_PREFIXES):
            die(f"[secrets] {name} is the Kitchen's own; a repository may not ask for it")
        if not isinstance(hint, dict):
            die(f"[secrets.{name}] must be a table with description and required")
        only(hint, ("description", "required"), f"[secrets.{name}]")
        if not isinstance(hint.get("description"), str) or not hint["description"].strip():
            die(f'[secrets.{name}] needs description = "…"')
        if not isinstance(hint.get("required"), bool):
            die(f"[secrets.{name}] needs required = true or false")
    github = table(k, "github", "[github]")
    only(github, ("repositories",), "[github]")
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
    return {"features": features, "apt": apt, "secrets": secrets, "siblings": siblings}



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
    }
    for key, v in assignments.items():
        print(f"{key}={shlex.quote(v)}")


def main(argv: list) -> None:
    command, args = (argv[0], argv[1:]) if argv else ("", [])
    arity = {"plan": 1, "secrets": 1, "features": 1, "box": 1}
    if arity.get(command) != len(args):
        die(f"usage: see {__file__}")
    if command == "secrets":
        secrets(kitchen(args[0]))
    elif command == "features":
        for name, need in kitchen(args[0])["features"].items():
            print(name, need)
    elif command == "box":
        box(kitchen(args[0]))
    else:
        plan(kitchen(args[0]))


if __name__ == "__main__":
    main(sys.argv[1:])

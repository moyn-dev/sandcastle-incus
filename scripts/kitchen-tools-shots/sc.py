"""The stand-in `sc` of the Tools page screenshots (#576): answers the two image reads of
`kitchen images:read` (kitchen/src/actions/sc.rs `image_aliases`, `images`) itself and hands every
other call to the Dashboard bench's stand-in.

  python3 -I sc.py <dir> <sc arguments>

  sc image alias list --project <p> --json   kitchen-box-latest and two builds kitchen-box-<UTC time>
  sc image list --all --project <p> --json   the two images, with createdAt

The build times count back from <dir>/image-time, the epoch the script wrote once, so every call
names the same builds.
"""

import json
import os
import runpy
import sys
import time

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import catalog  # noqa: E402

DIR = sys.argv[1]
ARGS = sys.argv[2:]


def now():
    try:
        with open(os.path.join(DIR, "image-time")) as f:
            return float(f.read())
    except FileNotFoundError:
        return time.time()


def builds():
    at = now()
    new, new_at = catalog.build_alias(catalog.IMAGE_NEW_HOURS, at)
    old, old_at = catalog.build_alias(catalog.IMAGE_OLD_HOURS, at)
    return [(new, new_at, catalog.FP_NEW, catalog.IMAGE_NEW_TOOLS), (old, old_at, catalog.FP_OLD, catalog.IMAGE_OLD_TOOLS)]


def repository_bakes():
    """The bakes the Launch Project holds now: the older alone, then both (<dir>/repo-phase)."""
    at = now()
    try:
        with open(os.path.join(DIR, "repo-phase")) as f:
            phase = int(f.read())
    except FileNotFoundError:
        phase = 1
    return [(f"{catalog.REPOSITORY_ALIAS}-" + time.strftime("%Y%m%d-%H%M%S", time.gmtime(at - hours * 3600)),
             at - hours * 3600, fp, tools) for hours, fp, tools in catalog.REPO_BAKES[:phase]]


def iso(epoch):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(epoch))


def is_image(*words):
    return ARGS[: len(words)] == list(words) and "--json" in ARGS


def log(kind):
    with open(os.path.join(DIR, "sc-calls.log"), "a") as f:
        f.write(f"{int(time.time() * 1000)}\tfast\t{kind}\t{' '.join(ARGS)}\n")


def main():
    if is_image("image", "alias", "list"):
        log("image-aliases")
        listed = [{"name": "kitchen-box-latest", "fingerprint": catalog.FP_NEW, "description": "The Box image Launches start from"}]
        listed += [{"name": name, "fingerprint": fp, "description": catalog.described(tools)} for name, _, fp, tools in builds()]
        oldest, _ = catalog.build_alias(catalog.IMAGE_OLDEST_HOURS, now())
        listed.append({"name": oldest, "fingerprint": catalog.FP_OLDEST, "description": ""})
        bakes = repository_bakes()
        newest, _, fp, tools = bakes[-1]
        listed.append({"name": catalog.REPOSITORY_ALIAS, "fingerprint": fp, "description": catalog.repository_described(newest, tools)})
        listed += [{"name": name, "fingerprint": fp, "description": ""} for name, _, fp, _ in bakes]
        print(json.dumps(listed))
        return 0
    if is_image("image", "list", "--all"):
        log("images")
        _, oldest_at = catalog.build_alias(catalog.IMAGE_OLDEST_HOURS, now())
        listed = [(name, at, fp) for name, at, fp, _ in builds() + repository_bakes()]
        listed.append(("", oldest_at, catalog.FP_OLDEST))
        print(json.dumps([{"name": name, "fingerprint": fp, "createdAt": iso(at), "description": ""}
                          for name, at, fp in listed]))
        return 0
    sys.argv = [os.path.join(HERE, "..", "kitchen-dashboard-bench", "sc.py"), DIR, *ARGS]
    runpy.run_path(sys.argv[0], run_name="__main__")
    return 0


if __name__ == "__main__":
    sys.exit(main())

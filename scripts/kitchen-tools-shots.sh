#!/usr/bin/env bash
# Screenshots of the Kitchen's Tools page (#576) with the Dashboard bench's 20 Boxes
# (scripts/kitchen-dashboard-bench/fleet.py), a fake upstream for GitHub, npm, Node and 1Password,
# two Box image builds, and a last state for most Boxes.
#
#   scripts/kitchen-tools-shots.sh <kitchen binary> [out dir]
#
# Loopback only, like the bench: an empty environment, a scratch HOME, KITCHEN_SC_BIN pointing at a
# stand-in (scripts/kitchen-tools-shots/sc.py, which hands what it does not answer to the bench's),
# KITCHEN_UPSTREAM_*_URL at scripts/kitchen-tools-shots/upstream.py, and a proxy that refuses every
# other outbound request. Writes to the out dir (default a new directory under /tmp):
#   tools-{desktop,phone}-{light,dark}.png                  /tools, full page, 1280x900 and 390x844
#   tools-others-{desktop,phone}-{light,dark}.png           /tools?boxes=others (20 Boxes)
#   tools-others-behind-codex-{desktop,phone}-{light,dark}.png  after a click on Codex's count
#   tools-relaunch-{button,sheet}-{desktop,phone}-{light,dark}.png  a running Box's relaunch button, and its sheet
#   tools-{waiting,failed-updates,image-history,not-installed}-{desktop,phone}-{light,dark}.png  one section or card each
#   tools.json, tools-others.json                           the page props (an Inertia visit)
#   server.log, upstream.log, sc-calls.log, refresh-*.log, images.log
#
#   SHOTS_PORT           loopback port of the Kitchen (default 18576)
#   SHOTS_UPSTREAM_PORT  loopback port of the fake upstream (default 18577)
#   BENCH_PLAYWRIGHT_DIR a directory with node_modules/playwright (default ~/bench-tools)
#   SHOTS_KEEP=1         keep the scratch directory
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bench="$root/scripts/kitchen-dashboard-bench"
helpers="$root/scripts/kitchen-tools-shots"
[ $# -ge 1 ] || { echo "usage: $0 <kitchen binary> [out dir]" >&2; exit 2; }
bin="$(realpath "$1")"
[ -x "$bin" ] || { echo "shots: $bin is not an executable Kitchen" >&2; exit 1; }

port="${SHOTS_PORT:-18576}"
upstream_port="${SHOTS_UPSTREAM_PORT:-18577}"
base="http://127.0.0.1:$port"
upstream="http://127.0.0.1:$upstream_port"
out="${2:-$(mktemp -d /tmp/kitchen-tools-shots.XXXXXX)}"
mkdir -p "$out"
out="$(realpath "$out")"

for p in "$port" "$upstream_port"; do
  if ss -ltn "sport = :$p" | grep -c LISTEN >/dev/null; then
    echo "shots: port $p is in use; set SHOTS_PORT or SHOTS_UPSTREAM_PORT" >&2
    exit 1
  fi
done

dir="$(mktemp -d /tmp/kitchen-tools-shots-run.XXXXXX)"
server="" fake=""
stop() { # <pid>
  [ -n "$1" ] || return 0
  kill "$1" 2>/dev/null || true
  for _ in $(seq 1 50); do kill -0 "$1" 2>/dev/null || break; sleep 0.2; done
  kill -9 "$1" 2>/dev/null || true
  wait "$1" 2>/dev/null || true
}
cleanup() {
  stop "$server"
  stop "$fake"
  pkill -f "$helpers/sc.py $dir" 2>/dev/null || true
  for f in server.log upstream.log sc-calls.log; do [ -f "$dir/$f" ] && cp "$dir/$f" "$out/" || true; done
  [ -n "${SHOTS_KEEP:-}" ] && echo "shots: scratch kept in $dir" >&2 || rm -rf "$dir"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
mkdir -p "$dir/home"
cd "$dir"

cat >"$dir/sc" <<WRAPPER
#!/bin/sh
exec "$(command -v python3)" -I "$helpers/sc.py" "$dir" "\$@"
WRAPPER
chmod +x "$dir/sc"
echo fast >"$dir/mode"
date +%s >"$dir/image-time"

simulate_token="shots-simulate-token"
cat >"$dir/.env" <<ENV
APP_NAME=Kitchen
APP_ENV=production
APP_DEBUG=false
APP_URL=$base
SERVER_PORT=$port
LOG_CHANNEL=stderr
LOG_LEVEL=info
DB_CONNECTION=sqlite
DATABASE_URL=sqlite://$dir/database.sqlite?mode=rwc
SESSION_DRIVER=database
CACHE_STORE=database
QUEUE_CONNECTION=database
KITCHEN_GITHUB_ORG=bench-org
KITCHEN_SIMULATE_GITHUB_TOKEN=$simulate_token
KITCHEN_SC_BIN=$dir/sc
KITCHEN_LAUNCH_PROJECT=/bench/acme/boxes
KITCHEN_REPOSITORY_IMAGES=false
KITCHEN_UPSTREAM_API_URL=$upstream/github
KITCHEN_UPSTREAM_NPM_URL=$upstream/npm
KITCHEN_UPSTREAM_NODE_URL=$upstream/node
KITCHEN_UPSTREAM_1PASSWORD_URL=$upstream/1password
ENV

# NO_PROXY lets the Kitchen reach the fake upstream on loopback; anything else meets the refusing proxy.
clean=(env -i PATH="/usr/bin:/bin" HOME="$dir/home" LANG=C.UTF-8
  HTTP_PROXY=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9
  https_proxy=http://127.0.0.1:9 NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost)
kitchen() { "${clean[@]}" "$bin" "$@"; }

python3 -I "$helpers/upstream.py" "$dir" "$upstream_port" 2>>"$dir/upstream.err" &
fake=$!
for _ in $(seq 1 50); do curl -fsS -o /dev/null "$upstream/node/index.json" 2>/dev/null && break; sleep 0.1; done
curl -fsS -o /dev/null "$upstream/node/index.json" || { cat "$dir/upstream.err" >&2; echo "shots: the fake upstream did not start" >&2; exit 1; }

kitchen key:generate >/dev/null
kitchen migrate --force >"$dir/migrate.log" 2>&1

"${clean[@]}" "$bin" >>"$dir/server.log" 2>&1 &
server=$!
for _ in $(seq 1 100); do
  kill -0 "$server" 2>/dev/null || { tail -20 "$dir/server.log" >&2; echo "shots: the server exited" >&2; exit 1; }
  curl -fsS -o /dev/null "$base/up" 2>/dev/null && break
  sleep 0.2
done
curl -fsS -o /dev/null "$base/up" || { echo "shots: the server did not answer /up within 20 s" >&2; exit 1; }

sign_in() { # <login> <cookie jar>
  local fields=()
  while IFS= read -r field; do fields+=(--data-urlencode "$field"); done \
    < <(python3 -I "$bench/fleet.py" sign-in "$1")
  curl -fsS -c "$2" -o /dev/null --data-urlencode "token=$simulate_token" "${fields[@]}" "$base/auth/simulate"
}
sign_in bob "$dir/bob.jar"
sign_in ada "$dir/ada.jar"
python3 -I "$bench/seed.py" "$dir/database.sqlite" >&2
python3 -I "$helpers/states.py" "$dir/database.sqlite" >&2

# The refresh once with every upstream answering, then once with Codex's releases answering 504:
# the page then says the lookup failed, with the last answer's age.
: >"$dir/upstream-fail"
kitchen upstream:refresh >"$out/refresh-answering.log" 2>&1
python3 -I "$helpers/backdate.py" "$dir/database.sqlite" 47 >&2
echo openai/codex >"$dir/upstream-fail"
kitchen upstream:refresh >"$out/refresh-codex-failing.log" 2>&1
grep -q $'\t504\t/github/repos/openai/codex/' "$dir/upstream.log" ||
  { echo "shots: the second refresh never asked about openai/codex" >&2; exit 1; }

# Two reads: the first sees bench-org/kitchen's older bake alone, the second the newer one too,
# which moved the stable alias; the older bake keeps the versions read while it was the newest.
echo 1 >"$dir/repo-phase"
kitchen images:read >"$out/images.log" 2>&1
echo 2 >"$dir/repo-phase"
kitchen images:read >>"$out/images.log" 2>&1
cat "$out/images.log" >&2

# The Tools page reads only the kept `sc ls` listing and never starts one, so without it every Box is
# `unknown` and none has a relaunch button. The Dashboard starts one behind the page (sc::refresh_behind),
# which the stand-in answers with 17 of the 20 Machines running.
curl -fsS -o /dev/null -b "$dir/ada.jar" "$base/"
python3 -I - "$dir/database.sqlite" <<'PY' || { echo "shots: no sc listing was kept" >&2; exit 1; }
import sqlite3, sys, time
db = sqlite3.connect(sys.argv[1], timeout=10)
tables = [t for (t,) in db.execute("select name from sqlite_master where type = 'table'")
          if any(c[1] == "key" for c in db.execute(f'pragma table_info("{t}")'))]
for _ in range(100):
    for table in tables:
        if db.execute(f'select 1 from "{table}" where key like ? and key not like ?',
                      ("%sc-listing:%", "%sc-listing:%:%")).fetchone():
            print(f"shots: the sc listing is kept in {table}", file=sys.stderr)
            sys.exit(0)
    time.sleep(0.2)
sys.exit(1)
PY

# The page props: an Inertia visit answers its page object as JSON. A stale X-Inertia-Version would
# answer 409, so it is read from the first page's data-page first.
version="$(curl -fsS -b "$dir/ada.jar" "$base/tools" | python3 -I -c '
import json, re, sys
m = re.search(r"<script data-page=\"[^\"]*\" type=\"application/json\">(.*?)</script>", sys.stdin.read(), re.S)
print((json.loads(m.group(1)).get("version") or "") if m else "")')"
for page in tools "tools?boxes=others"; do
  name="$(echo "$page" | sed 's/?boxes=/-/')"
  curl -fsS -b "$dir/ada.jar" -H 'X-Inertia: true' -H "X-Inertia-Version: $version" \
    -H 'X-Requested-With: XMLHttpRequest' \
    "$base/$page" | python3 -I -m json.tool >"$out/$name.json" ||
    echo "shots: the Inertia visit of /$page gave no JSON (see $out/$name.json)" >&2
done
python3 -I - "$out/tools-others.json" >&2 <<'PY'
import json, sys
try:
    props = json.load(open(sys.argv[1])).get("props", {})
except ValueError:
    props = {}
print("shots: props keys:", ", ".join(sorted(props)))
PY

python3 -I - "$dir/browser.json" "$dir/ada.jar" "$base" "$out" <<'PY'
import json, sys
path, jar, base, out = sys.argv[1:]
cookies = []
for line in open(jar):
    http_only = line.startswith("#HttpOnly_")
    if http_only:
        line = line[len("#HttpOnly_"):]
    if not line.strip() or line.startswith("#"):
        continue
    domain, _, cpath, secure, expires, name, value = line.rstrip("\n").split("\t")
    cookies.append({"name": name, "value": value, "domain": domain, "path": cpath, "httpOnly": http_only,
                    "secure": secure == "TRUE", "expires": int(expires) if int(expires) > 0 else -1})
json.dump({"base": base, "cookies": cookies, "out": out}, open(path, "w"))
PY
node "$helpers/browser.js" "$dir/browser.json"

stop "$server"; server=""
stop "$fake"; fake=""
for p in "$port" "$upstream_port"; do
  ! ss -ltn "sport = :$p" | grep -c LISTEN >/dev/null || echo "shots: something still listens on $p" >&2
done
echo "$out"

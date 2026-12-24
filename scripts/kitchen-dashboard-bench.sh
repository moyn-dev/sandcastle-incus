#!/usr/bin/env bash
# Measures the Kitchen Dashboard (#567) the same way before and after each change: a Kitchen with
# 20 Boxes, simulated GitHub and a stand-in `sc`, each fast, slow and silent in turn.
#
#   scripts/kitchen-dashboard-bench.sh [kitchen binary]
#
# Without a binary it builds bin/kitchen (scripts/kitchen-build.sh, assets built in). It runs on
# loopback only and touches no real `sc`, no ~/.config/sandcastle and no network: the Kitchen runs
# with an empty environment, a scratch HOME, KITCHEN_SC_BIN pointing at the stand-in and an HTTP
# proxy that refuses every outbound request.
#
# For each mode in BENCH_MODES (default "fast slow silent") the stand-in `sc` and simulated GitHub
# both turn to that mode (fast: no wait; slow: sc 5 s and GitHub 5 s a call; silent: 120 s, longer
# than any timeout the Kitchen sets), the server restarts, and the bench measures:
#   idle      the sc calls and GitHub answers of BENCH_WINDOW_S seconds with no page open
#   server    BENCH_SERVER_RUNS GET / with curl and the session cookie: time to first byte, bytes
#   browser   BENCH_LOADS loads of / in Chromium (scripts/kitchen-dashboard-bench/browser.js)
#   stream    in BENCH_STREAM_MODES, the bytes /dashboard/stream sends over BENCH_STREAM_S seconds,
#             first while no agent works (idle) and then while one Box's agent works (working), with
#             the usage sampler (`schedule:run`) every minute as on a Kitchen; a Kitchen without the
#             stream (before #567 step 2) is recorded as such
# and writes a Markdown table per mode to stdout, the raw results and results.json to the output
# directory, and screenshots at 1280x800 and 390x844 per mode.
#
#   BENCH_OUT          output directory (default: a new directory under /tmp)
#   BENCH_PORT         loopback port of the Kitchen (default 18567)
#   BENCH_MODES        default "fast slow silent"
#   BENCH_SERVER_RUNS  default 20
#   BENCH_LOADS        default 5
#   BENCH_WINDOW_S     seconds observed after each load, and of the idle count (default 60)
#   BENCH_SLOW_S       a slow call's wait (default 5); BENCH_SILENT_S a silent one's (default 120)
#   BENCH_STREAM_MODES modes with the stream phase (default "fast"; empty for none)
#   BENCH_STREAM_S     seconds of each stream phase (default 180)
#   BENCH_PLAYWRIGHT_DIR  a directory with node_modules/playwright (default ~/bench-tools)
#   BENCH_KEEP=1       keep the scratch directory
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
helpers="$root/scripts/kitchen-dashboard-bench"
if [ $# -ge 1 ]; then
  bin="$(realpath "$1")"
else
  "$root/scripts/kitchen-build.sh" >&2
  bin="$root/bin/kitchen"
fi
[ -x "$bin" ] || { echo "bench: $bin is not an executable Kitchen" >&2; exit 1; }

port="${BENCH_PORT:-18567}"
base="http://127.0.0.1:$port"
modes="${BENCH_MODES:-fast slow silent}"
server_runs="${BENCH_SERVER_RUNS:-20}"
loads="${BENCH_LOADS:-5}"
window_s="${BENCH_WINDOW_S:-60}"
slow_s="${BENCH_SLOW_S:-5}"
silent_s="${BENCH_SILENT_S:-120}"
# Stream phases run only in modes the bench runs at all.
stream_modes=""
for m in ${BENCH_STREAM_MODES-fast}; do
  for n in $modes; do [ "$m" = "$n" ] && stream_modes="$stream_modes $m"; done
done
stream_s="${BENCH_STREAM_S:-180}"
out="${BENCH_OUT:-$(mktemp -d /tmp/kitchen-dashboard-bench.XXXXXX)}"
mkdir -p "$out"
out="$(realpath "$out")"
: >"$out/raw.jsonl"

if ss -ltn "sport = :$port" | grep -c LISTEN >/dev/null; then
  echo "bench: port $port is in use; set BENCH_PORT" >&2
  exit 1
fi

dir="$(mktemp -d /tmp/kitchen-dashboard-bench-run.XXXXXX)"
server=""
sampler=""
curl_pid=""
settle_pid=""
kill_sampler() { # at the bench's exit: at once, whatever it is doing
  [ -n "$sampler" ] || return 0
  # The loop leads its own process group once setsid ran; before that it is one process.
  kill -- "-$sampler" 2>/dev/null || kill "$sampler" 2>/dev/null || true
  wait "$sampler" 2>/dev/null || true
  sampler=""
}

cleanup() {
  [ -z "$curl_pid" ] || kill "$curl_pid" 2>/dev/null || true
  [ -z "$settle_pid" ] || kill "$settle_pid" 2>/dev/null || true
  kill_sampler
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  # A silent stand-in sleeps on after the Kitchen gave up on it.
  pkill -f "$helpers/sc.py $dir" 2>/dev/null || true
  [ -n "${BENCH_KEEP:-}" ] || rm -rf "$dir"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
mkdir -p "$dir/home"
cd "$dir"

# The stand-in `sc`. The Kitchen runs `sc` with only PATH, HOME and a few more variables, so the
# wrapper carries the scratch directory itself.
cat >"$dir/sc" <<WRAPPER
#!/bin/sh
exec "$(command -v python3)" -I "$helpers/sc.py" "$dir" "\$@"
WRAPPER
chmod +x "$dir/sc"
echo fast >"$dir/mode"
printf 'slow %s\nsilent %s\n' "$slow_s" "$silent_s" >"$dir/sleeps"

simulate_token="bench-simulate-token"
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
KITCHEN_UPSTREAM_API_URL=
ENV

# An empty environment: no real sc, no ~/.config, no proxy or token of the caller's. The proxy
# refuses every outbound HTTP request the Kitchen might send.
clean=(env -i PATH="/usr/bin:/bin" HOME="$dir/home" LANG=C.UTF-8
  HTTP_PROXY=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9
  https_proxy=http://127.0.0.1:9 NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost)
kitchen() { "${clean[@]}" "$@"; }

kitchen "$bin" key:generate >/dev/null
kitchen "$bin" migrate --force >"$dir/migrate.log" 2>&1

start_server() { # <github delay ms>
  # Not through the function: `$!` of a backgrounded function is a subshell, not the server.
  "${clean[@]}" KITCHEN_SIMULATE_GITHUB_DELAY_MS="$1" "$bin" >>"$dir/server.log" 2>&1 &
  server=$!
  for _ in $(seq 1 100); do
    kill -0 "$server" 2>/dev/null && curl -fsS -o /dev/null "$base/up" 2>/dev/null && return 0
    kill -0 "$server" 2>/dev/null || { tail -20 "$dir/server.log" >&2; echo "bench: the server exited" >&2; exit 1; }
    sleep 0.2
  done
  echo "bench: the server did not answer /up within 20 s" >&2
  exit 1
}
stop_server() {
  kill "$server" 2>/dev/null || true
  # A graceful stop waits for requests still on a silent `sc` or GitHub: give it 10 s.
  for _ in $(seq 1 50); do kill -0 "$server" 2>/dev/null || break; sleep 0.2; done
  kill -9 "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
  pkill -f "$helpers/sc.py $dir" 2>/dev/null || true
  server=""
}

sign_in() { # <login> <cookie jar>
  local fields=()
  while IFS= read -r field; do fields+=(--data-urlencode "$field"); done \
    < <(python3 -I "$helpers/fleet.py" sign-in "$1")
  curl -fsS -c "$2" -o /dev/null --data-urlencode "token=$simulate_token" "${fields[@]}" "$base/auth/simulate"
}

snapshots() {
  sqlite3 "$dir/database.sqlite" "select count(*) from cache where key like '%t3:snapshot:%' and value like '%Running%'"
}

# Setup, in fast mode: the people, the 20 Boxes, the usage and activity samples, the T3 snapshots.
start_server 0
sign_in bob "$dir/bob.jar"
sign_in ada "$dir/ada.jar"
python3 -I "$helpers/seed.py" "$dir/database.sqlite" >&2
# The usage sampler is a scheduled task: two runs, some seconds apart, give each Box CPU and
# memory and its agents' activity. `schedule:run` runs every task due this minute; with an empty
# KITCHEN_UPSTREAM_API_URL, repository images off and cleanup off by default none reaches out.
kitchen "$bin" schedule:run >>"$dir/schedule.log" 2>&1
sleep 5
kitchen "$bin" schedule:run >>"$dir/schedule.log" 2>&1
running="$(python3 -I -B -c "import sys; sys.path.insert(0, '$helpers'); import fleet; print(sum(b['running'] for b in fleet.BOXES))")"
for _ in $(seq 1 120); do
  [ "$(snapshots)" -ge "$running" ] && break
  sleep 0.5
done
[ "$(snapshots)" -ge "$running" ] || { echo "bench: the t3-attention tick stored $(snapshots) of $running snapshots" >&2; exit 1; }
echo "bench: $(snapshots) T3 snapshots, $(sqlite3 "$dir/database.sqlite" 'select count(*) from box_usage_samples') usage and $(sqlite3 "$dir/database.sqlite" 'select count(*) from box_activity_samples') activity samples" >&2
stop_server

# A Kitchen's scheduler runs the usage and activity samplers every minute; the bench runs none.
# The loop starts schedule:run every 60 s and checks <dir>/sampler.stop before each run and every
# second between runs, so a stop waits for one run at most.
start_sampler() {
  rm -f "$dir/sampler.stop"
  setsid bash -c 'while :; do
      [ -e "'"$dir"'/sampler.stop" ] && exit 0
      started=$(date +%s)
      "$@" schedule:run >>"'"$dir"'/schedule.log" 2>&1 || echo "bench: schedule:run failed" >>"'"$dir"'/schedule.log"
      while [ $(($(date +%s) - started)) -lt 60 ]; do
        [ -e "'"$dir"'/sampler.stop" ] && exit 0
        sleep 1
      done
    done' sampler "${clean[@]}" "$bin" &
  sampler=$!
}

# Lets a sample under way end, so none of it lands in the next phase.
stop_sampler() {
  [ -n "$sampler" ] || return 0
  : >"$dir/sampler.stop"
  wait "$sampler" 2>/dev/null || true
  sampler=""
}

activity_samples() { sqlite3 "$dir/database.sqlite" 'select count(*) from box_activity_samples'; }

stream_phase() { # <mode> <activity: idle | working>
  echo "$2" >"$dir/activity"
  # The answers before the change were otherwise: one sample with the new answers, then two
  # t3-attention ticks (15 s each), before anything is counted. A sample that stored no activity
  # leaves the phase unsettled, and the report says so.
  local before settled=true
  before="$(activity_samples)"
  "${clean[@]}" "$bin" schedule:run >>"$dir/schedule.log" 2>&1 &
  settle_pid=$!
  wait "$settle_pid" || settled=false
  # Every running Box needs its sample with the new answers, the working one included.
  [ "$(activity_samples)" -ge $((before + running)) ] || settled=false
  sleep 30 &
  settle_pid=$!
  wait "$settle_pid"
  settle_pid=""
  start_sampler
  local file="$dir/stream-$1-$2.txt" code=0
  # In the background with a wait, which a signal interrupts at once. curl ends at its --max-time
  # with exit 28, which is the phase's end; its exit and time are recorded, so a stream that ended
  # early is not counted as a whole window.
  curl -sS -N -b "$dir/ada.jar" --max-time "$stream_s" -o "$file" \
    -w '%{http_code} %{time_total} %{content_type}' "$base/dashboard/stream" >"$file.head" 2>/dev/null &
  curl_pid=$!
  wait "$curl_pid" || code=$?
  curl_pid=""
  stop_sampler
  rm -f "$dir/activity"
  python3 -I "$helpers/stream.py" "$file" "$1" "$2" "$stream_s" "$(cat "$file.head") exit=$code settled=$settled" \
    >>"$out/raw.jsonl"
}

count_github() { grep -c 'simulated GitHub answers' "$dir/server.log" || true; }
count_sc() { [ -f "$dir/sc-calls.log" ] && wc -l <"$dir/sc-calls.log" || echo 0; }

for mode in $modes; do
  case "$mode" in
    fast) delay_ms=0 ;;
    slow) delay_ms=$((slow_s * 1000)) ;;
    silent) delay_ms=$((silent_s * 1000)) ;;
    *) echo "bench: unknown mode $mode" >&2; exit 1 ;;
  esac
  echo "$mode" >"$dir/mode"
  echo "bench: mode $mode (sc and GitHub wait $delay_ms ms a call)" >&2
  start_server "$delay_ms"

  # Idle: what the background readers alone cost over the window.
  gh0=$(count_github) t0=$(date +%s%3N)
  sleep "$window_s" & wait $!  # a wait, which a signal interrupts at once
  python3 -I - "$dir/sc-calls.log" "$t0" "$(date +%s%3N)" "$mode" "$(($(count_github) - gh0))" >>"$out/raw.jsonl" <<'PY'
import json, sys
log, start, end, mode, github = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4], int(sys.argv[5])
calls = {}
for line in open(log):
    at, _, kind, _ = line.split("\t", 3)
    if start <= int(at) < end:
        calls[kind] = calls.get(kind, 0) + 1
calls["total"] = sum(calls.values())
print(json.dumps({"mode": mode, "phase": "idle", "seconds": (end - start) / 1000, "sc_calls": calls, "github_answers": github}))
PY

  # Server time: GET / with the session cookie.
  sc0=$(count_sc) gh0=$(count_github)
  times=()
  for _ in $(seq 1 "$server_runs"); do
    times+=("$(curl -sS -o /dev/null -b "$dir/ada.jar" --max-time 400 -w '%{http_code} %{time_starttransfer} %{size_download}' "$base/")")
  done
  plain="$(curl -sS -o /dev/null -b "$dir/ada.jar" --max-time 400 -w '%{size_download}' "$base/")"
  packed="$(curl -sS -o /dev/null -b "$dir/ada.jar" --max-time 400 -H 'Accept-Encoding: gzip, br' -w '%{size_download} %header{content-encoding}' "$base/")"
  python3 -I - "$mode" "$plain" "$packed" "$(($(count_sc) - sc0))" "$(($(count_github) - gh0))" "${times[@]}" >>"$out/raw.jsonl" <<'PY'
import json, statistics, sys
mode, plain, packed, sc, github = sys.argv[1], int(sys.argv[2]), sys.argv[3].split(), int(sys.argv[4]), int(sys.argv[5])
runs = [line.split() for line in sys.argv[6:]]
ttfb = [float(t) * 1000 for _, t, _ in runs]
print(json.dumps({
    "mode": mode, "phase": "server", "runs": len(runs),
    "statuses": sorted({code for code, _, _ in runs}),
    "ttfb_ms_median": round(statistics.median(ttfb)), "ttfb_ms_min": round(min(ttfb)), "ttfb_ms_max": round(max(ttfb)),
    "bytes_identity": plain, "bytes_compressed": int(packed[0]),
    "content_encoding": packed[1] if len(packed) > 1 else "identity",
    "sc_calls_total": sc, "github_answers_total": github,
}))
PY

  # The browser.
  python3 -I - "$dir/browser.json" "$dir/ada.jar" <<PY
import json, sys
cookies = []
for line in open(sys.argv[2]):
    http_only = line.startswith("#HttpOnly_")
    if http_only:
        line = line[len("#HttpOnly_"):]
    if not line.strip() or line.startswith("#"):
        continue
    domain, _, path, secure, expires, name, value = line.rstrip("\n").split("\t")
    cookies.append({"name": name, "value": value, "domain": domain, "path": path, "httpOnly": http_only,
                    "secure": secure == "TRUE", "expires": int(expires) if int(expires) > 0 else -1})
json.dump({"base": "$base", "cookies": cookies, "loads": $loads, "windowMs": $window_s * 1000, "settleMs": 3000,
           "scLog": "$dir/sc-calls.log", "serverLog": "$dir/server.log", "out": "$dir/browser-$mode.jsonl",
           "screenshots": "$out", "mode": "$mode"}, open(sys.argv[1], "w"))
PY
  : >"$dir/browser-$mode.jsonl"
  node "$helpers/browser.js" "$dir/browser.json"
  sed 's/^{/{"phase":"browser",/' "$dir/browser-$mode.jsonl" >>"$out/raw.jsonl"


  stop_server
done

# The stream phases come after every mode's other phases: their samples stay in the database, so
# no later mode's pages see more history than they would without them.
for mode in $stream_modes; do
  case "$mode" in
    fast) delay_ms=0 ;;
    slow) delay_ms=$((slow_s * 1000)) ;;
    silent) delay_ms=$((silent_s * 1000)) ;;
    *) echo "bench: unknown stream mode $mode" >&2; exit 1 ;;
  esac
  echo "$mode" >"$dir/mode"
  echo "bench: stream in mode $mode, $stream_s s idle and $stream_s s with one Box working" >&2
  start_server "$delay_ms"
  stream_phase "$mode" idle
  stream_phase "$mode" working
  stop_server
done

cp "$dir/server.log" "$out/server.log"
cp "$dir/sc-calls.log" "$out/sc-calls.log"
python3 -I "$helpers/report.py" "$out/raw.jsonl" "$out/results.json"
echo "bench: results in $out" >&2

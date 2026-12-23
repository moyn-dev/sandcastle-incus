#!/usr/bin/env bash
# Proves a built Kitchen binary runs alone: it starts the binary in an empty directory with an
# empty PATH, then fetches /healthz, the home page and every asset the page links, signs in
# through simulated GitHub, and launches a Box through a stand-in for `sc` with a real queue worker.
#
#   scripts/kitchen-smoke.sh <kitchen binary> [expected commit]
set -euo pipefail

bin="$(realpath "$1")"
expected_commit="${2:-}"
port="${KITCHEN_SMOKE_PORT:-18473}"
base="http://127.0.0.1:${port}"

dir="$(mktemp -d)"
server=""
worker=""
cleanup() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  [ -z "$worker" ] || kill "$worker" 2>/dev/null || true
  chmod -R u+w "$dir"
  rm -rf "$dir"
}
trap cleanup EXIT
cd "$dir"

# An empty environment and a PATH with nothing on it: the binary can reach no Node and no tool.
# In production the Kitchen answers only the host in APP_URL, so the probe's host must be it.
clean=(env -i PATH=/nonexistent APP_ENV=production APP_DEBUG=false APP_URL="$base" SERVER_PORT="$port"
  KITCHEN_GITHUB_ORG=smoke-org KITCHEN_SIMULATE_GITHUB_TOKEN=smoke-simulate-token
  QUEUE_CONNECTION=database KITCHEN_SC_BIN="$dir/sc" KITCHEN_LAUNCH_PROJECT=/smoke/acme/boxes)

# A stand-in for `sc`: it lists the Machine once it was created, keeps what a Box would be sent,
# and prints what a Box prints.
bash_bin="$(command -v bash)" tar_bin="$(command -v tar)" cat_bin="$(command -v cat)"
cat >sc <<STAND_IN
#!$bash_bin
echo "\$*" >>"$dir/sc-commands"
case "\$1" in
  ls)
    if [ -e "$dir/sc-created" ]; then
      echo '{"listings":[{"entries":[{"name":"smoke-user-kitchen-7","kind":"machine","state":"running","privateIP":"10.9.8.7"}]}]}'
    else
      echo '{"listings":[{"entries":[]}]}'
    fi ;;
  create) echo "\$*" >"$dir/sc-created" ;;
  connect)
    # No command after the Box: the web terminal's shell. It says so and waits for a line.
    if [ \$# -eq 2 ]; then echo "terminal ready on \$2"; read -r _; exit 0; fi
    case "\${*: -1}" in
      true) ;;
      *'tar -x'*) "$tar_bin" -t >"$dir/sc-box-files" ;;
      *'box.sh secrets'*)
        "$cat_bin" >"$dir/sc-secrets"
        echo '== 4. box'
        echo '-- repo: smoke-org/kitchen'
        echo '   done 1s'
        echo 'Thread path: /threads/smoke'
        echo '== 5. pairing'
        echo 'Pairing URL: http://0.0.0.0:3773/pair#token=smokepairingtoken'
        echo 'App link: t3code://pair?token=smokepairingtoken'
        echo 'Pairing id: smoke-pairing' ;;
      # The Kitchen's read of T3 (actions/t3.sh): the launch's pairing is still unused.
      'bash -s')
        "$cat_bin" >/dev/null
        echo 'Pairings: [{"id":"smoke-pairing","expiresAt":"2099-01-01T00:00:00Z"}]'
        echo 'Devices: []'
        echo 'Threads: {"threads":[]}' ;;
      *) echo "sc stand-in: unexpected command: \$*" >&2; exit 2 ;;
    esac ;;
  *) echo "sc stand-in: unexpected command: \$*" >&2; exit 2 ;;
esac
STAND_IN
chmod +x sc

# Only the server, the queue worker and the scheduler write the page assets into their directory.
"${clean[@]}" "$bin" --help >/dev/null
[ "$(ls -A)" = sc ] || { echo "smoke: kitchen --help wrote into its directory: $(ls -A)" >&2; exit 1; }
chmod a-w "$dir"
key="$("${clean[@]}" "$bin" key:generate --show)"
chmod u+w "$dir"
"${clean[@]}" APP_KEY="$key" "$bin" migrate --force
[ ! -e public ] || { echo "smoke: kitchen migrate wrote the page assets" >&2; exit 1; }
"${clean[@]}" APP_KEY="$key" "$bin" >server.log 2>&1 &
server=$!

fail() {
  cat server.log >&2
  echo "smoke: $1" >&2
  exit 1
}

for _ in $(seq 1 50); do
  curl -fsS "$base/healthz" >healthz.json 2>/dev/null && break
  kill -0 "$server" 2>/dev/null || fail "the server exited"
  sleep 0.2
done
grep -q '"status":"ok"' healthz.json || fail "/healthz did not answer ok within 10 seconds"
cat healthz.json; echo
if [ -n "$expected_commit" ]; then
  grep -q "\"commit\":\"${expected_commit}\"" healthz.json || { echo "smoke: /healthz does not answer commit ${expected_commit}" >&2; exit 1; }
fi

curl -fsS "$base/" >home.html
grep -q 'Kitchen' home.html
grep -q '&quot;component&quot;:&quot;Home&quot;\|"component":"Home"' home.html

assets="$(grep -o '/build/assets/[A-Za-z0-9._-]*' home.html | sort -u)"
[ -n "$assets" ] || { echo "smoke: the home page links no built assets" >&2; exit 1; }
for asset in $assets; do
  curl -fsS -o /dev/null "$base$asset"
  echo "200 $asset"
done

status="$(curl -sS -o refused.html -w '%{http_code}' -d token=smoke-simulate-token -d login=outsider -d member=false "$base/auth/simulate")"
[ "$status" = 403 ] || fail "a simulated non-member got HTTP $status, not 403"
grep -q 'SignInRefused' refused.html || fail "a simulated non-member did not get the refusal page"
status="$(curl -sS -o /dev/null -w '%{http_code}' -d token=wrong -d login=smoke "$base/auth/simulate")"
[ "$status" = 403 ] || fail "a wrong simulate token got HTTP $status, not 403"

curl -fsS -c jar -o /dev/null -d token=smoke-simulate-token -d login=Smoke-User "$base/auth/simulate"
curl -fsS -b jar "$base/" >signed-in.html
grep -q '&quot;login&quot;:&quot;smoke-user&quot;\|"login":"smoke-user"' signed-in.html || fail "the home page does not name the signed-in login"
echo "signed in as smoke-user through simulated GitHub"
grep -q '&quot;component&quot;:&quot;Dashboard&quot;\|"component":"Dashboard"' signed-in.html || fail "a signed-in person's home page is not the Dashboard"
grep -q '&quot;view&quot;:&quot;active&quot;\|"view":"active"' signed-in.html || fail "the Dashboard does not open on the active Boxes"
curl -fsS -b jar "$base/settings" | sed 's/&quot;/"/g; s|\\/|/|g' >settings.html
grep -q '"component":"Settings/Show"' settings.html || fail "/settings did not render the Settings page"
curl -fsS -b jar "$base/warnings" | sed 's/&quot;/"/g; s|\\/|/|g' >warnings.html
grep -q '"component":"Warnings"' warnings.html || fail "/warnings did not render the Warnings page"
moved="$(curl -sS -b jar -o /dev/null -w '%{http_code} %{redirect_url}' "$base/boxes?view=others")"
[ "$moved" = "302 $base/?view=others" ] || fail "/boxes?view=others answered $moved, not a redirect to /?view=others"
echo "the Dashboard, Warnings, Settings and the /boxes redirect answer"

"${clean[@]}" APP_KEY="$key" "$bin" queue:work >worker.log 2>&1 &
worker=$!
launch_failed() {
  cat worker.log >&2
  fail "$1"
}
curl -fsS -c jar -o /dev/null -d token=smoke-simulate-token -d login=smoke-user \
  -d read=smoke-org/kitchen -d issues='smoke-org/kitchen#7' "$base/auth/simulate"
job="$(curl -sS -b jar -c jar -o /dev/null -w '%{redirect_url}' -X POST -H 'Sec-Fetch-Site: same-origin' "$base/smoke-org/kitchen/issues/7")"
case "$job" in "$base"/jobs/*) ;; *) launch_failed "the launch did not answer with its job page but with '$job'" ;; esac
for _ in $(seq 1 100); do
  curl -fsS -b jar "$job" | sed 's/&quot;/"/g; s|\\/|/|g' >job.html
  grep -q '"state":"\(done\|failed\)"' job.html && break
  sleep 0.2
done
grep -q '"state":"done"' job.html || launch_failed "the launch job did not end as done"
grep -q '"pairing_url":"http://10.9.8.7:3773/pair#token=smokepairingtoken"' job.html || launch_failed "the job page does not show the launcher the pairing link"
grep -q -- '--image kitchen-box-latest' sc-created || launch_failed "the Machine was not created from the Box image"
grep -qx 'box/box.sh' sc-box-files || launch_failed "the binary did not send the Box's files"
grep -qx "GH_RENEWAL_URL=$base/api/github-token" sc-secrets || launch_failed "the Box was not handed the Kitchen's renewal URL"
# The Box gets the Kitchen's installation token and a renewal secret (#296). The launcher's simulated token
# starts with `simulated:`, and neither it nor a refresh token reaches the Box, a page or a log.
grep -q "^GH_TOKEN=ghs_" sc-secrets || launch_failed "the Box was not handed the Kitchen's installation token"
! grep -q -e 'simulated' -e '^GH_REFRESH' sc-secrets || launch_failed "the Box was handed the launcher's GitHub token or refresh token"
secret="$(sed -n 's/^GH_RENEWAL_SECRET=//p' sc-secrets)"
case "$secret" in kitchen_box_*) ;; *) launch_failed "the Box was not handed a renewal secret" ;; esac
! grep -q -e 'simulated:' -e 'ghs_' -e "$secret" job.html server.log worker.log ||
  launch_failed "a GitHub token or the renewal secret is on the job page or in a log file"
! grep -rqa -e 'simulated:' -e "$secret" storage || launch_failed "a GitHub token or the renewal secret is at rest under storage/"
! grep -q smokepairingtoken server.log worker.log || launch_failed "the pairing token is in a log file"
renewed="$(curl -fsS --data-urlencode "secret=$secret" "$base/api/github-token")"
case "$renewed" in access_token=ghs_*) ;; *) fail "POST /api/github-token did not renew the Box's token with its secret" ;; esac
code="$(curl -sS -o /dev/null -w '%{http_code}' -d secret=kitchen_box_NotThisBoxsSecret0123456789 "$base/api/github-token")"
[ "$code" = 403 ] || fail "a renewal secret no Box has got HTTP $code, not 403"
# The launch log reached phase 4, so the Box proved its secret and it is the current one. The log names the
# caller and which secret it was, and holds no secret.
grep 'a Box renewed its GitHub token' server.log | grep -c -e 'box=smoke-user-kitchen-7.*client=127\.0\.0\.1.*secret="current"' >/dev/null ||
  fail "the renewal is not in the log with its Box, the caller's address and secret=\"current\""
grep "GitHub token renewal was refused" server.log | grep -c 'secret="unknown"' >/dev/null ||
  fail "the refused renewal is not in the log with secret=\"unknown\""
! grep -q kitchen_box_ server.log worker.log || fail "a renewal secret is in a log file"
echo "launched the Box smoke-user-kitchen-7 through the queue worker, $(wc -l <sc-box-files) Box files sent"

# Pull requests and pasted references: the redirects, the fork refusal, and a launch on the head branch.
curl -fsS -c jar -o /dev/null -d token=smoke-simulate-token -d login=smoke-user -d read=smoke-org/kitchen \
  -d issues='smoke-org/kitchen#7' -d pulls='smoke-org/kitchen#8' -d forks='smoke-org/kitchen#9' "$base/auth/simulate"
answer() { curl -sS -b jar -o /dev/null -w '%{http_code} %{redirect_url}' "$@"; }
[ "$(answer "$base/go?url=https%3A%2F%2Fgithub.com%2Fsmoke-org%2Fkitchen%2Fpull%2F8%2Ffiles")" = "303 $base/smoke-org/kitchen/pull/8" ] ||
  fail "a pasted pull request URL did not lead to its launch page"
[ "$(answer "$base/go?url=kitchen%237")" = "303 $base/smoke-org/kitchen/issues/7" ] || fail "kitchen#7 did not lead to the issue"
[ "$(answer "$base/go?url=not+a+target")" = "400 " ] || fail "a pasted text that names nothing is not a 400"
[ "$(answer "$base/smoke-org/kitchen/issues/8")" = "302 $base/smoke-org/kitchen/pull/8" ] ||
  fail "an issue number that is a pull request did not lead to the pull request"
[ "$(answer "$base/smoke-org/kitchen/7")" = "308 $base/smoke-org/kitchen/issues/7" ] || fail "/<org>/<repo>/<n> did not lead to the issue"
[ "$(answer "$base/other-org/kitchen")" = "404 " ] || fail "another organization's repository is not a 404"
[ "$(answer "$base/smoke-org/kitchen/pull/9")" = "422 " ] || fail "a pull request from a fork is not refused"
job="$(curl -sS -b jar -c jar -o /dev/null -w '%{redirect_url}' -X POST -H 'Sec-Fetch-Site: same-origin' "$base/smoke-org/kitchen/pull/8")"
case "$job" in "$base"/jobs/*) ;; *) launch_failed "the pull request's launch did not answer with its job page but with '$job'" ;; esac
for _ in $(seq 1 100); do
  curl -fsS -b jar "$job" | sed 's/&quot;/"/g; s|\\/|/|g' >job.html
  grep -q '"state":"\(done\|failed\)"' job.html && break
  sleep 0.2
done
grep -q '"state":"done"' job.html || launch_failed "the pull request's launch job did not end as done"
grep -q '^create /smoke/acme/boxes/smoke-user-kitchen-pr8 ' sc-commands || launch_failed "the pull request's Box was not created"
grep -q 'box.sh smoke-org/kitchen pull 8 - 3773' sc-commands || launch_failed "the Box was not set up for the pull request"
echo "launched the Box smoke-user-kitchen-pr8 for a pull request"

# The web terminal. The launch moved the GitHub token to the Box, so the person signs in again.
curl -fsS -c jar -o /dev/null -d token=smoke-simulate-token -d login=smoke-user \
  -d read=smoke-org/kitchen "$base/auth/simulate"
terminal="$base/boxes/smoke-user-kitchen-7/terminal"
curl -fsS -b jar "$terminal" | sed 's/&quot;/"/g; s|\\/|/|g' | grep -c '"component":"Boxes/Terminal"' >/dev/null || fail "the terminal page did not render"
upgrade=(-H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13'
  -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==')
status="$(curl -sS -b jar -o /dev/null -w '%{http_code}' "${upgrade[@]}" -H 'Origin: https://elsewhere.example' "$terminal/socket")"
[ "$status" = 403 ] || fail "the terminal's socket answered another origin with HTTP $status, not 403"
# curl does not speak WebSocket here: it prints the frames as they come, and the shell's first
# line is in the first one. The time limit ends the connection, which hangs the shell up.
curl -sS -b jar -N --max-time 3 -o terminal.frames "${upgrade[@]}" -H "Origin: $base" "$terminal/socket" 2>/dev/null || true
grep -aq 'terminal ready on /smoke/acme/boxes/smoke-user-kitchen-7' terminal.frames || fail "the terminal's socket did not carry the shell's output"
echo "opened a terminal on smoke-user-kitchen-7 over the WebSocket"

echo "smoke: ok ($(find . -type f | wc -l) files in the run directory)"

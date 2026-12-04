#!/usr/bin/env bash
# Proves a built Kitchen binary runs alone: it starts the binary in an empty directory with an
# empty PATH, then fetches /healthz, the home page and every asset the page links, and signs in
# through simulated GitHub.
#
#   scripts/kitchen-smoke.sh <kitchen binary> [expected commit]
set -euo pipefail

bin="$(realpath "$1")"
expected_commit="${2:-}"
port="${KITCHEN_SMOKE_PORT:-18473}"
base="http://127.0.0.1:${port}"

dir="$(mktemp -d)"
server=""
cleanup() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  chmod -R u+w "$dir"
  rm -rf "$dir"
}
trap cleanup EXIT
cd "$dir"

# An empty environment and a PATH with nothing on it: the binary can reach no Node and no tool.
# In production the Kitchen answers only the host in APP_URL, so the probe's host must be it.
clean=(env -i PATH=/nonexistent APP_ENV=production APP_DEBUG=false APP_URL="$base" SERVER_PORT="$port"
  KITCHEN_GITHUB_ORG=smoke-org KITCHEN_SIMULATE_GITHUB_TOKEN=smoke-simulate-token)

# Only the server, the queue worker and the scheduler write the page assets into their directory.
"${clean[@]}" "$bin" --help >/dev/null
[ -z "$(ls -A)" ] || { echo "smoke: kitchen --help wrote into its directory: $(ls -A)" >&2; exit 1; }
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

echo "smoke: ok ($(find . -type f | wc -l) files in the run directory)"

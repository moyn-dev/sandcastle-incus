#!/usr/bin/env bash
# Proves that a built Kitchen sets up and uses its own GitHub App, against kitchen-mock in place
# of GitHub. Both run on loopback; nothing leaves this machine. No step needs a browser.
#
#   scripts/kitchen-github-app-check.sh <kitchen binary> <kitchen-mock binary>
#
# kitchen-mock is cmd/kitchen-mock (internal/e2e/kitchenmock/README.md):
#   go build -o /tmp/kitchen-mock ./cmd/kitchen-mock
set -euo pipefail

bin="$(realpath "$1")"
mock_bin="$(realpath "$2")"
port="${KITCHEN_CHECK_PORT:-18474}"
mock_port="${KITCHEN_CHECK_MOCK_PORT:-18475}"
base="http://127.0.0.1:${port}"
github="http://127.0.0.1:${mock_port}"

dir="$(mktemp -d)"
server="" mock=""
cleanup() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  [ -z "$mock" ] || kill "$mock" 2>/dev/null || true
  rm -rf "$dir"
}
trap cleanup EXIT
cd "$dir"

fail() {
  [ ! -e server.log ] || tail -n 30 server.log >&2
  echo "check: $1" >&2
  exit 1
}
status() { curl -sS -o /dev/null -w '%{http_code}' "$@"; }
# An Inertia page's props, with the HTML escaping of the first page load undone.
page() { curl -sS "$@" | sed 's/&quot;/"/g; s/&amp;/\&/g; s|\\/|/|g'; }
prop() { python3 -c 'import json,re,sys
html=sys.stdin.read()
found=re.search(r"\{\"component\".*\}", html)
value=json.loads(found.group(0))["props"]
for key in sys.argv[1].split("."):
    value=value[int(key)] if isinstance(value, list) else value[key]
print(value if isinstance(value, str) else json.dumps(value))' "$1"; }

"$mock_bin" -listen "127.0.0.1:${mock_port}" -no-tls -hosts 127.0.0.1 -data "$dir/mock" >mock.log 2>&1 &
mock=$!

# The Kitchen as `sc-adm kitchen deploy` without a client ID leaves it, pointed at the mock.
kitchen=(env -i PATH=/usr/bin:/bin APP_ENV=production APP_DEBUG=false APP_URL="$base" SERVER_PORT="$port"
  LOG_CHANNEL=stderr SESSION_DRIVER=database CACHE_STORE=database QUEUE_CONNECTION=database
  KITCHEN_GITHUB_ORG=acme KITCHEN_ADMINS=alice GITHUB_URL="$github" GITHUB_CLIENT_ID= GITHUB_CLIENT_SECRET=)
key="$("${kitchen[@]}" "$bin" key:generate --show)"
kitchen+=(APP_KEY="$key")
"${kitchen[@]}" "$bin" migrate --force >/dev/null 2>&1
"${kitchen[@]}" "$bin" >server.log 2>&1 &
server=$!
for _ in $(seq 1 50); do
  curl -fsS "$base/healthz" >/dev/null 2>&1 && curl -fsS "$github/_mock/apps" >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS "$base/healthz" >/dev/null || fail "the Kitchen did not answer /healthz"

echo "== a stranger before the operator"
[ "$(status "$base/setup/github-app")" = 403 ] || fail "the setup page opened without a link"
[ "$(status "$base/setup/github-app?token=a-guess")" = 403 ] || fail "a guessed token opened the setup"
[ "$(status "$base/setup/github-app/callback?code=x&state=y")" = 403 ] || fail "the callback worked without a setup"
[ "$(curl -sS -o /dev/null -w '%{redirect_url}' "$base/auth/github/redirect")" = "$base/" ] || fail "sign-in did not say that there is no App yet"

echo "== the setup link"
link="$("${kitchen[@]}" "$bin" github-app:setup-link 2>/dev/null)"
case "$link" in "$base/setup/github-app?token="*) ;; *) fail "the command printed no setup link but '$link'" ;; esac
[ "$(curl -sS -c jar -o /dev/null -w '%{redirect_url}' "$link")" = "$base/setup/github-app" ] || fail "the link did not open the setup"
[ "$(status "$link")" = 403 ] || fail "the link worked a second time"

echo "== the manifest goes to GitHub, the code comes back"
page -b jar -c jar "$base/setup/github-app" >offer.html
[ "$(prop step <offer.html)" = offer ] || fail "the setup page does not offer the setup"
action="$(prop action <offer.html)"
case "$action" in "$github/organizations/acme/settings/apps/new?state="*) ;; *) fail "the form does not post to GitHub's page for a new App: $action" ;; esac
prop manifest <offer.html >manifest.json
back="$(curl -sS -o /dev/null -w '%{redirect_url}' --data-urlencode "manifest@manifest.json" "$action")"
case "$back" in "$base/setup/github-app/callback?code="*) ;; *) fail "GitHub did not send the operator back: $back" ;; esac
[ "$(status "$back")" = 403 ] || fail "another browser finished the setup with the operator's code"
[ "$(curl -sS -b jar -c jar -o /dev/null -w '%{redirect_url}' "$back")" = "$base/setup/github-app" ] || fail "the callback did not finish the setup"
page -b jar "$base/setup/github-app" >created.html
[ "$(prop step <created.html)" = created ] || fail "the setup page does not say the App is set up"
slug="$(prop app.slug <created.html)"
curl -fsS "$github/_mock/apps" >apps.json
python3 - "$base" apps.json <<'PY' || fail "GitHub has no App with the Kitchen's webhook address"
import json, sys
apps = json.load(open(sys.argv[2]))
app = apps[0]["app"]
assert len(apps) == 1 and app["webhook_url"] == sys.argv[1] + "/api/github/webhook", app
PY
client_secret="$(python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["app"]["client_secret"])' <apps.json)"
webhook_secret="$(python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["app"]["webhook_secret"])' <apps.json)"
[ -n "$(find . -name "*.sqlite*" -size +0 -print -quit)" ] || fail "the Kitchen's database is not in the run directory"
echo "GitHub created the App $slug"

echo "== afterwards the link is dead and the secrets are not readable"
[ -z "$("${kitchen[@]}" "$bin" github-app:setup-link 2>/dev/null)" ] || fail "the command still prints a setup link"
[ "$(status "$base/setup/github-app")" = 403 ] || fail "the setup page still opens for a stranger"
for secret in "$client_secret" "$webhook_secret" "BEGIN RSA PRIVATE KEY"; do
  # Everything the Kitchen wrote is in this directory. The mock's own files hold the secrets by nature.
  ! grep -rqa --exclude=apps.json --exclude=mock.log --exclude-dir=mock -- "$secret" . ||
    fail "a secret of the App is readable in the database, a log or the page"
done

echo "== sign-in with the stored App"
[ "$(curl -sS -L -b jar2 -c jar2 -o /dev/null -w '%{url_effective}' "$base/auth/github/redirect")" = "$base/" ] || fail "the sign-in did not come back to the home page"
page -b jar2 "$base/" >home.html
[ "$(prop user.login <home.html)" = alice ] || fail "the home page does not name alice"

echo "== the status page"
page -b jar2 "$base/admin/github-app" >status.html
[ "$(prop sign_in <status.html)" = stored ] || fail "the status page does not say sign-in uses the stored App"
[ "$(prop installations.0.account <status.html)" = acme ] || fail "the status page does not list the installation on acme"
[ "$(prop missing <status.html)" = "[]" ] || fail "the status page names something missing: $(prop missing <status.html)"
! grep -q -- "$client_secret\|$webhook_secret\|PRIVATE KEY" status.html || fail "the status page holds a secret"
[ "$(status "$base/admin/github-app")" = 302 ] || fail "a guest got the status page"

echo "== webhooks"
deliver() { curl -fsS -H 'content-type: application/json' -d "$1" "$github/_mock/webhooks" | python3 -c 'import json,sys; print(json.load(sys.stdin)["status"])'; }
[ "$(deliver '{"event":"issues","action":"closed","repository":"acme/widgets","number":1}')" = 200 ] || fail "a signed webhook was not accepted"
[ "$(deliver '{"event":"issues","action":"closed","repository":"acme/widgets","number":1,"badly_signed":true}')" = 401 ] || fail "a badly signed webhook was not refused"

echo "== the App's own token"
curl -fsS -H 'content-type: application/json' -d '{"repository":"acme/widgets","number":1,"state":"closed"}' "$github/_mock/issue" >/dev/null
state="$("${kitchen[@]}" "$bin" github-app:target-state acme/widgets 1 2>/dev/null)"
[ "$state" = "closed Make the widgets shine" ] || fail "the App's token did not read the issue's state: '$state'"
curl -fsS "$github/_mock/requests" >requests.json
python3 - requests.json <<'PY' || fail "the read did not use an installation token"
import json, sys
log = json.load(open(sys.argv[1]))
minted = [r for r in log if r["path"].endswith("/access_tokens") and r["who"].startswith("app:") and r["status"] == 201]
read = [r for r in log if r["path"].endswith("/repos/acme/widgets/issues/1") and r["who"].startswith("installation:")]
assert minted and read, (len(minted), len(read))
PY

echo "== two owners: the organization and a person's account (#407)"
install() { curl -fsS -H 'content-type: application/json' -d "$1" "$github/_mock/installations" | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'; }
acme_id="$(install '{"account":"acme","permissions":{"contents":"write","issues":"write","metadata":"read","packages":"read","pull_requests":"write"}}')"
alice_id="$(install '{"account":"alice","permissions":{"contents":"write","issues":"write","metadata":"read","pull_requests":"write"}}')"
page -b jar2 "$base/admin/github-app" >owners.html
python3 - owners.html "$github" "$slug" "$acme_id" "$alice_id" <<'PY' || fail "the status page does not tell the two owners apart"
import json, re, sys
html, github, slug, acme, alice = sys.argv[1:]
props = json.loads(re.search(r"\{\"component\".*\}", open(html).read()).group(0))["props"]
types = {i["account"]: i["account_type"] for i in props["installations"]}
assert types == {"acme": "organization", "alice": "user"}, types
assert props["app"]["install_url"] == f"{github}/apps/{slug}/installations/new", props["app"]
missing = props["missing"]
org = f"The installation on acme has not granted the permission members: read. An owner of acme accepts it at {github}/organizations/acme/settings/installations/{acme}."
person = f"alice accepts it on their own account at {github}/settings/installations/{alice}."
assert org in missing, missing
assert any(s.startswith("The installation on alice has not granted the permission packages: read.") and s.endswith(person) for s in missing), missing
assert "make_public" not in props, props["make_public"]
PY

echo "== the same Kitchen under network admission"
kill "$server"
wait "$server" 2>/dev/null || true
"${kitchen[@]}" KITCHEN_ADMISSION=network "$bin" >>server.log 2>&1 &
server=$!
for _ in $(seq 1 50); do curl -fsS "$base/healthz" >/dev/null 2>&1 && break; sleep 0.2; done
page -b jar2 "$base/admin/github-app" >network.html
python3 - network.html "$github" "$slug" <<'PY' || fail "the network status page does not say how to make the App public"
import json, re, sys
html, github, slug = sys.argv[1:]
props = json.loads(re.search(r"\{\"component\".*\}", open(html).read()).group(0))["props"]
assert props["admission"] == "network", props.get("admission")
url = f"{github}/organizations/acme/settings/apps/{slug}/advanced"
assert props["make_public"]["url"] == url, props["make_public"]
assert "App settings → Advanced → Make public" in props["make_public"]["sentence"], props["make_public"]
# A network Kitchen asks no membership, so it names no members permission.
assert not any("members: read" in s for s in props["missing"]), props["missing"]
assert any("packages: read" in s for s in props["missing"]), props["missing"]
PY

echo "the Kitchen set up its GitHub App, signs in with it, takes its webhooks, reads with its token and tells two owners apart"

#!/usr/bin/env bash
# Run only on a disposable, empty local Incus daemon with a default root disk.
# The networkless test appliance has admin access to this daemon during the run.
set -euo pipefail
cd "$(dirname "$0")/.."
host() { sudo -n incus "$@"; }
projects=$(host project list local: -f csv -c n)
instances=$(host list local: -f csv -c n --all-projects)
if [[ "$projects" != "default (current)" && "$projects" != default ]] || [[ -n "$instances" ]]; then
    echo "Use an empty local Incus test daemon" >&2
    exit 1
fi
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
# Redirect only the two GitHub origins in the test builds. Production has
# no release source override available through the update API.
sed -e 's@https://github.com"@http://127.0.0.1:9880"@' -e 's@https://api.github.com"@http://127.0.0.1:9880"@' internal/update/check.go >"$d/check.go"
printf '{"Replace":{"%s/internal/update/check.go":"%s/check.go"}}' "$PWD" "$d" >"$d/overlay.json"
export CGO_ENABLED=0
go build -overlay "$d/overlay.json" -ldflags "-X github.com/moyn-dev/sandcastle-incus/internal/cli.version=1.0.0" -o "$d/sandcastle-admin" ./cmd/sandcastle
go build -overlay "$d/overlay.json" -ldflags "-X github.com/moyn-dev/sandcastle-incus/internal/cli.version=1.1.0" -o "$d/sandcastle" ./cmd/sandcastle
go build -o "$d/fixture" ./scripts/testdata/delegated-update

host project create local:scup-infra -c features.profiles=false -c features.images=false
appliance() { host --project scup-infra "$@"; }
cleanup() {
    appliance delete local:scup-auth-app --force || true
    host project delete local:scup-infra
    rm -rf "$d"
}
trap cleanup EXIT
appliance init images:debian/13 local:scup-auth-app --no-profiles \
    -s "$(host profile device get local:default root pool)" \
    -c security.idmap.isolated=true -c security.idmap.size=65536 \
    -c user.sandcastle.kind=auth-app -c user.sandcastle.binary-version=v1.0.0
appliance config device add local:scup-auth-app incus-socket proxy bind=instance \
    listen=unix:/var/tmp/incus.sock connect=unix:/var/lib/incus/unix.socket mode=0600
appliance start local:scup-auth-app
guest() { appliance exec local:scup-auth-app -- "$@"; }
for file in sandcastle-admin sandcastle fixture; do
 appliance file push "$d/$file" "local:scup-auth-app/root/$file"
done
guest bash -se <<'APPLIANCE'
set -euo pipefail
mkdir -p /var/lib/incus /var/lib/sandcastle/auth /release
ln -sf /var/tmp/incus.sock /var/lib/incus/unix.socket
cd /release
tar -czf "sandcastle-linux-$(dpkg --print-architecture).tar.gz" -C /root sandcastle
sha256sum *.tar.gz >checksums.txt
install /root/sandcastle-admin /usr/local/bin/sandcastle-admin
install /root/sandcastle-admin /usr/local/bin/sc
systemd-run --quiet --collect --unit=sc-release /root/fixture
cat >/etc/systemd/system/sandcastle-auth-app.service <<'UNIT'
[Service]
Environment=SANDCASTLE_INCUS_PROJECT_PREFIX=scup SANDCASTLE_AUTH_INGRESS_MODE=cloudflare SANDCASTLE_REMOTE=local
ExecStart=/usr/local/bin/sandcastle-admin auth-app serve --database /var/lib/sandcastle/auth/auth.db --auth-hostname test.invalid --admin-github-users operator
UNIT
systemctl daemon-reload
systemctl start sandcastle-auth-app
curl -fsS --retry 10 --retry-connrefused --retry-delay 1 http://127.0.0.1:9444/healthz
before=$(systemctl show -p MainPID --value sandcastle-auth-app)
mkdir -p /tmp/operator
chown nobody /tmp/operator
SANDCASTLE_AUTH_TOKEN=$(cat /run/operator-token)
export SANDCASTLE_AUTH_TOKEN
operator() {
 timeout 90 runuser -u nobody -- env HOME=/tmp/operator INCUS_CONF=/nonexistent SANDCASTLE_AUTH_HOSTNAME=http://127.0.0.1:9444 sc admin update --via-auth "$@"
}
runuser -u nobody -- test ! -w /var/lib/incus/unix.socket
operator --check
cp checksums.txt /root/checksums.good
sed -i 's/^[0-9a-f]\{64\}/0000000000000000000000000000000000000000000000000000000000000000/' checksums.txt
if operator --yes --json >/tmp/rejected 2>&1; then
    echo "Update accepted a corrupt release" >&2
    exit 1
fi
operator --status | grep 'checksum mismatch'
cmp /root/sandcastle-admin /usr/local/bin/sandcastle-admin
test "$before" = "$(systemctl show -p MainPID --value sandcastle-auth-app)"
cp /root/checksums.good checksums.txt
operator --yes --json | tee /tmp/outcome
grep -Eq '"state":[[:space:]]*"succeeded"' /tmp/outcome
operator --status | grep succeeded
operator --check
test "$before" != "$(systemctl show -p MainPID --value sandcastle-auth-app)"
cmp /root/sandcastle /usr/local/bin/sandcastle-admin
systemctl is-active sandcastle-auth-app
curl -fsS http://127.0.0.1:9444/healthz
APPLIANCE
test "$(appliance config get local:scup-auth-app user.sandcastle.binary-version)" = v1.1.0
echo "PASS: unprivileged CLI updated the Auth App in place and recovered job status"

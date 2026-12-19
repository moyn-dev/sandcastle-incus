#!/usr/bin/env bash
# The live probe 472-snapshot (#472, plan PR 05): kitchen-mock serves temporary bare Git repositories on loopback,
# and the Kitchen's launch::image_at reads them (kitchen/tests/image_snapshot_live.rs). The mock moves the default
# branch between the tree and blob requests; the probe compares the snapshot with `git ls-tree` and `git cat-file`
# of the pinned commit and reads the mock's request log. Needs go, git and cargo. Writes the log under
# logs/kitchen-e2e/472-snapshot-<UTC time>/ and leaves nothing running.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d /tmp/kitchen-472-snapshot.XXXXXX)"
logs="$root/logs/kitchen-e2e/472-snapshot-$(date -u +%Y%m%d-%H%M%S)"
mkdir -p "$logs"
mock_pid=""
cleanup() {
  [ -z "$mock_pid" ] || kill "$mock_pid" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

(cd "$root" && go build -o "$work/kitchen-mock" ./cmd/kitchen-mock)
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
"$work/kitchen-mock" -no-tls -listen "127.0.0.1:$port" -data "$work/data" \
  -seed "$root/kitchen/tests/fixtures/image-snapshot-seed.json" >"$logs/mock.log" 2>&1 &
mock_pid=$!
for _ in $(seq 50); do
  curl -fsS -o /dev/null "http://127.0.0.1:$port/_mock/requests" 2>/dev/null && break
  sleep 0.2
done

{
  echo "# 472-snapshot $(date -u +%FT%TZ)"
  echo "checkout $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet HEAD -- || echo ' with uncommitted changes')"
  echo "mock http://127.0.0.1:$port, data $work/data"
} >"$logs/run.md"
status=0
(cd "$root/kitchen" && KITCHEN_472_MOCK_URL="http://127.0.0.1:$port" KITCHEN_472_MOCK_DATA="$work/data" \
  cargo test --test image_snapshot_live -- --ignored --nocapture) >"$logs/probe.log" 2>&1 || status=$?
curl -fsS "http://127.0.0.1:$port/_mock/requests" >"$logs/requests.json"
{ grep -E "^472-snapshot|^test result|panicked" "$logs/probe.log" || tail -n 20 "$logs/probe.log"; } | tee -a "$logs/run.md"
echo "exit $status" | tee -a "$logs/run.md"
echo "logs: $logs"
exit "$status"

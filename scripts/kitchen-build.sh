#!/usr/bin/env bash
# Builds the Kitchen release binary with the page assets built in, as bin/kitchen.
# The binary needs no Node and no files beside it at run time.
#
#   KITCHEN_TARGET   Rust target triple. The release builds the static musl targets.
#   KITCHEN_ARCHIVE  Also write kitchen/dist/<name>.tar.gz, the GitHub release asset.
#   KITCHEN_VERSION  Defaults to `git describe`. KITCHEN_COMMIT defaults to HEAD.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root/kitchen"

version="$(git describe --tags --always --dirty)"
export KITCHEN_VERSION="${KITCHEN_VERSION:-${version#v}}"
export KITCHEN_COMMIT="${KITCHEN_COMMIT:-$(git rev-parse HEAD)}"

npm ci --no-audit --no-fund
npm run build

cargo build --release --locked --features embed-assets ${KITCHEN_TARGET:+--target "$KITCHEN_TARGET"}

mkdir -p "$root/bin"
install -m 0755 "target/${KITCHEN_TARGET:+$KITCHEN_TARGET/}release/kitchen" "$root/bin/kitchen"
echo "built bin/kitchen ${KITCHEN_VERSION} (${KITCHEN_COMMIT})"

if [ -n "${KITCHEN_ARCHIVE:-}" ]; then
  mkdir -p dist
  tar -C "$root/bin" -czf "dist/${KITCHEN_ARCHIVE}.tar.gz" kitchen
  echo "wrote kitchen/dist/${KITCHEN_ARCHIVE}.tar.gz"
fi

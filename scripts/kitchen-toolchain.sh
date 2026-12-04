#!/usr/bin/env bash
# Installs the Rust pinned in kitchen/rust-toolchain.toml with rustup, plus an optional target.
# CI and the release use it; a laptop without rustup builds with whatever Rust it has.
#
#   scripts/kitchen-toolchain.sh [target triple]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
channel="$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' "$root/kitchen/rust-toolchain.toml")"
[ -n "$channel" ] || { echo "kitchen-toolchain: no channel in kitchen/rust-toolchain.toml" >&2; exit 1; }

if ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
  export PATH="$HOME/.cargo/bin:$PATH"
  [ -z "${GITHUB_PATH:-}" ] || echo "$HOME/.cargo/bin" >>"$GITHUB_PATH"
fi

rustup toolchain install "$channel" --profile minimal --component rustfmt,clippy ${1:+--target "$1"}
cd "$root/kitchen"
rustc --version

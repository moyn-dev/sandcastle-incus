#!/usr/bin/env bash
# Starts the Kitchen for development: the server, a queue worker and Vite, with reload.
# The first run creates kitchen/.env with a fresh APP_KEY and the SQLite database.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../kitchen"

[ -d node_modules ] || npm install --no-audit --no-fund
if [ ! -f .env ]; then
  cp .env.example .env
  cargo run --quiet -- key:generate
fi
cargo run --quiet -- migrate

exec npm run dev

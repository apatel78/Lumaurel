#!/usr/bin/env bash
# Runs the app on http://localhost:3000/app/ against the Neon "dev" branch (a copy of production).
# Builds the web app first, and stops whatever is already on port 3000.
set -euo pipefail
cd "$(dirname "$0")/.."
URL="$(grep '^DEV_DATABASE_URL=' .env | cut -d= -f2- | tr -d "'\"")"
[ -n "$URL" ] || { echo "DEV_DATABASE_URL is missing from .env" >&2; exit 1; }
(cd web && npm run build)
lsof -tiTCP:3000 -sTCP:LISTEN | xargs kill 2>/dev/null || true
echo "Starting on http://localhost:3000/app/ (Ctrl-C to stop)"
DATABASE_URL="$URL" exec cargo run

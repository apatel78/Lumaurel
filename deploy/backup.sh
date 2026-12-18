#!/usr/bin/env bash
# Encrypted database backup to your Mac (complements the GitHub Actions backup).
#   deploy/backup.sh                 # writes ~/lumaurel-backups/lumaurel-YYYY-MM-DD.dump.age
# Needs: brew install postgresql@18 age (and put its bin on PATH), and an age key (age-keygen -o ~/lumaurel-backup-key.txt).
# Reads DATABASE_URL from deploy/production.env and AGE_RECIPIENT from the environment
# (or derives it from ~/lumaurel-backup-key.txt).
set -euo pipefail
cd "$(dirname "$0")/.."
LOCAL_ENV="${LOCAL_ENV:-deploy/production.env}"
OUT_DIR="${OUT_DIR:-$HOME/lumaurel-backups}"
KEY_FILE="${KEY_FILE:-$HOME/lumaurel-backup-key.txt}"
DB_URL="$(grep -E '^DATABASE_URL=' "$LOCAL_ENV" | tail -n1 | cut -d= -f2-)"
[ -n "$DB_URL" ] || { echo "DATABASE_URL missing in $LOCAL_ENV" >&2; exit 1; }
RECIPIENT="${AGE_RECIPIENT:-$(age-keygen -y "$KEY_FILE")}"
# sslmode=verify-full needs a CA to check against: use the system's trusted roots.
export PGSSLROOTCERT="${PGSSLROOTCERT:-system}"
mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/lumaurel-$(date +%F).dump.age"
pg_dump --format=custom --no-owner "$DB_URL" | age -r "$RECIPIENT" -o "$OUT"
echo "Wrote $OUT ($(du -h "$OUT" | cut -f1))"
echo "Restore: age -d -i $KEY_FILE $OUT | PGSSLROOTCERT=system pg_restore --no-owner --dbname NEW_DATABASE_URL"

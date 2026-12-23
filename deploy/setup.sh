#!/usr/bin/env bash
# Puts Lumaurel online, start to finish: checks your tools, asks for your database and time zone, makes the keys,
# deploys to AWS, turns on the daily sync, and prints the link that sets the app up.
#
#   deploy/setup.sh
#
# Safe to run again: it keeps deploy/production.env as it is and only asks for what's missing.
set -euo pipefail
cd "$(dirname "$0")/.."

export NAME="${NAME:-lumaurel}" LOCAL_ENV="${LOCAL_ENV:-deploy/production.env}"
die() { echo "error: $*" >&2; exit 1; }
ask() { local a; read -r -p "$1" a || die "stopped"; printf '%s' "$a"; }
yes() { case "$(ask "$1 [y/N] ")" in [yY]*) return 0 ;; *) return 1 ;; esac; }
value() { { grep -E "^$1=" "$LOCAL_ENV" 2>/dev/null || true; } | tail -n1 | cut -d= -f2-; }
# set_value KEY VALUE: in place of the KEY= line, or at the end. The value travels in the environment, so it
# isn't visible to other programs and its characters mean nothing special.
set_value() {
  local tmp; tmp="$(mktemp)"
  V="$2" awk -v k="$1" 'index($0, k "=") == 1 { if (!done) print k "=" ENVIRON["V"]; done = 1; next } { print } END { if (!done) print k "=" ENVIRON["V"] }' "$LOCAL_ENV" > "$tmp"
  cat "$tmp" > "$LOCAL_ENV"; rm -f "$tmp"
}

echo "==> Checking your tools"
MISSING=
for c in git docker aws jq openssl; do command -v "$c" >/dev/null || MISSING="$MISSING $c"; done
[ -z "$MISSING" ] || die "not installed:$MISSING
       Mac:   brew install awscli jq   (and Docker Desktop from docker.com)
       Other: docs/deploy.md has the links"
docker info >/dev/null 2>&1 || die "Docker isn't running. Open it, then run this again"
[ -z "$(git status --porcelain)" ] || die "you have uncommitted changes. Commit them first: the working folder is what gets built"
aws sts get-caller-identity >/dev/null 2>&1 || {
  echo "    You're not signed in to AWS. Opening the sign-in page…"
  aws login || die "couldn't sign in. Update the AWS CLI if it doesn't know 'aws login', then run this again"
  aws sts get-caller-identity >/dev/null || die "still not signed in to AWS"
}
if [ -z "${REGION:-}" ] && [ -z "$(aws configure get region 2>/dev/null || true)" ]; then
  R="$(ask "AWS region, ideally near your database [us-east-1]: ")"
  R="${R:-us-east-1}"
  [[ "$R" =~ ^[a-z]{2}(-[a-z]+)+-[0-9]$ ]] || die "\"$R\" isn't a region name like us-east-1"
  aws configure set region "$R"
fi

echo "==> Your settings ($LOCAL_ENV)"
if [ ! -f "$LOCAL_ENV" ]; then
  (umask 077; cp deploy/production.env.example "$LOCAL_ENV")
fi
chmod 600 "$LOCAL_ENV"
case "$(value DATABASE_URL)" in ""|*USER:PASSWORD@*)
  cat <<'T'

    Create a free Postgres database at https://neon.com, open the project, press Connect and copy the
    connection string (it starts with postgresql://). It won't show here as you paste it.

T
  for try in 1 2 3; do
    read -r -s -p "Connection string: " DB || die "stopped"; echo
    # Neon's page may wrap it: psql 'postgresql://…'
    DB="$(printf '%s' "$DB" | tr -d "'\"[:space:]")"; DB="${DB#psql}"
    # A direct connection (not Neon's pooler), always encrypted and checked.
    DB="${DB%%\?*}"; DB="${DB/-pooler./.}"
    if [[ "$DB" =~ ^postgres(ql)?://[^:/@]+:[^@]+@[^/@]+/[^/]+$ ]]; then
      echo "    Checking the database…"
      # The address goes in through the environment, so it doesn't show in the list of running programs.
      if DB="$DB?sslmode=require" docker run --rm -e DB postgres:17 sh -c 'PGCONNECT_TIMEOUT=20 psql "$DB" -Atc "select 1"' >/dev/null 2>&1; then break; fi
      echo "    Couldn't connect with that. Copy it again, password included."
    else
      echo "    That doesn't look like a whole connection string (postgresql://name:password@address/database)."
    fi
    [ "$try" -lt 3 ] || die "no working database. Run this again when you have the connection string"
  done
  set_value DATABASE_URL "$DB?sslmode=verify-full"

  HERE="$(readlink /etc/localtime 2>/dev/null | sed -n 's:.*/zoneinfo/::p')"; HERE="${HERE:-America/New_York}"
  while :; do
    TZ_NAME="$(ask "Your time zone [$HERE]: ")"; TZ_NAME="${TZ_NAME:-$HERE}"
    [[ "$TZ_NAME" =~ ^[A-Za-z_]+(/[A-Za-z0-9_+-]+)*$ ]] && [ -f "/usr/share/zoneinfo/$TZ_NAME" ] && break
    echo "    \"$TZ_NAME\" isn't a time zone name like America/Chicago."
  done
  set_value APP_TIMEZONE "$TZ_NAME" ;;
esac
# Keys are only ever made for blank lines: a new ENCRYPTION_KEY would lock you out of saved bank access.
[ -n "$(value SECRET_KEY_BASE)" ] || set_value SECRET_KEY_BASE "$(openssl rand -hex 64)"
[ -n "$(value ENCRYPTION_KEY)" ] || set_value ENCRYPTION_KEY "$(openssl rand -base64 32)"
if [ -z "$(value SETUP_TOKEN)" ] && [ -z "$(value APP_URL)" ]; then set_value SETUP_TOKEN "$(openssl rand -hex 16)"; fi

echo "==> Deploying. The first build takes several minutes"
# main has already passed these tests on GitHub, and running them here needs Rust and a local database.
SKIP_TESTS=1 deploy/deploy.sh
deploy/scheduler.sh

echo
echo "Optional: turn the app off by itself if this AWS account's bill passes \$1 in a month."
echo "It should stay free for one person, so this is only for when something goes wrong."
if yes "Set that up?"; then deploy/killswitch.sh || echo "    That didn't work. Try it later: deploy/killswitch.sh"; fi

URL="$(deploy/deploy.sh --print-url)"
echo
echo "Lumaurel is online at $URL"
TOKEN="$(value SETUP_TOKEN)"
[ -z "$TOKEN" ] || printf '\nOpen this link to create your passkey (it works once):\n\n  %s/setup?token=%s\n' "$URL" "$TOKEN"
echo
echo "Save a copy of $LOCAL_ENV in your password manager: without its ENCRYPTION_KEY you'd have to link your banks again."

#!/usr/bin/env bash
# Deploys the app to AWS Lambda in one command.
#
#   deploy/deploy.sh               # build, upload settings, test the new version, then switch to it
#   deploy/deploy.sh --env-only    # change settings only (no rebuild)
#   deploy/deploy.sh --print-url   # print the app's address
#   deploy/deploy.sh --rollback N  # send traffic back to version N
#   deploy/deploy.sh --code-only   # new code only, keeping the stored settings (used by GitHub Actions)
#
# Needs the AWS CLI v2 (signed in), Docker and jq. Reads deploy/production.env
# (see production.env.example). REGION and NAME can be set in the environment.
#
# What it creates: one Lambda function with a public Function URL on its "live"
# alias, a role that can only read this app's settings and write its logs, an
# encrypted Parameter Store entry, and a log group kept for 7 days.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="${NAME:-lumaurel}"
LOCAL_ENV="${LOCAL_ENV:-deploy/production.env}"
PARAM="/$NAME/env"
ZIP=target/lambda/lambda.zip
MODE="${1:-}"

die() { echo "error: $*" >&2; exit 1; }
case "$MODE" in ""|--env-only|--code-only|--print-url|--rollback) ;; *) die "unknown option $MODE";; esac
for c in aws jq; do command -v "$c" >/dev/null || die "$c is not installed (brew install awscli jq)"; done
REGION="${REGION:-$(aws configure get region 2>/dev/null || true)}"
export AWS_REGION="${REGION:-us-east-1}" AWS_PAGER=""

if [ "$MODE" = "--print-url" ]; then
  aws lambda get-function-url-config --function-name "$NAME" --qualifier live --query FunctionUrl --output text | sed 's:/*$::'
  exit 0
fi
if [ "$MODE" = "--rollback" ]; then
  [ -n "${2:-}" ] || die "which version? List them: aws lambda list-versions-by-function --function-name $NAME"
  aws lambda update-alias --function-name "$NAME" --name live --function-version "$2" >/dev/null
  echo "Now serving version $2"
  exit 0
fi

LOG_GROUP="/aws/lambda/$NAME"

# ---- Checks before anything changes ----
if [ "$MODE" != "--code-only" ]; then
[ -f "$LOCAL_ENV" ] || die "$LOCAL_ENV not found. Run: cp deploy/production.env.example $LOCAL_ENV  and fill it in"
value() { { grep -E "^$1=" "$LOCAL_ENV" || true; } | tail -n1 | cut -d= -f2- ; }
for k in DATABASE_URL SECRET_KEY_BASE ENCRYPTION_KEY; do
  [ -n "$(value "$k")" ] || die "$k is empty in $LOCAL_ENV"
done
if grep -qE '^(export )?DEV_AUTH_BYPASS=' "$LOCAL_ENV"; then
  die "DEV_AUTH_BYPASS is in $LOCAL_ENV. It turns off sign-in; remove it."
fi
case "$(value DATABASE_URL)" in *sslmode=verify-full*) ;; *) die "DATABASE_URL must end with ?sslmode=verify-full (encrypted AND certificate-checked)";; esac
fi

ACCOUNT="$(aws sts get-caller-identity --query Account --output text)" || die "not signed in to AWS. Run: aws login"
# GitHub Actions logs of a public repo are public: hide the account number there.
[ -z "${GITHUB_ACTIONS:-}" ] || echo "::add-mask::$ACCOUNT"
echo "==> AWS account $ACCOUNT, region $AWS_REGION, function $NAME"

if aws lambda get-function --function-name "$NAME" >/dev/null 2>&1; then EXISTS=1; else EXISTS=; fi
if [ -n "$EXISTS" ] && [ "$(aws lambda get-function-concurrency --function-name "$NAME" --query ReservedConcurrentExecutions --output text 2>/dev/null)" = "0" ]; then
  die "the app is turned off (spending kill switch or --stop). Check deploy/killswitch.sh --status, then deploy/killswitch.sh --restore"
fi
if [ "$MODE" = "--env-only" ]; then
  [ -n "$EXISTS" ] || die "nothing is deployed yet. Run deploy/deploy.sh first"
elif [ "$MODE" = "--code-only" ]; then
  # GitHub Actions: CI already ran the tests and built $ZIP. Only the code changes.
  [ -n "$EXISTS" ] || die "nothing is deployed yet. Run deploy/deploy.sh from your computer first"
  [ -f "$ZIP" ] || die "$ZIP not found (build it first)"
else
  [ -z "$(git status --porcelain)" ] || die "uncommitted changes. Commit them first: the working folder is what gets built."
  command -v docker >/dev/null || die "docker is not installed"
  if [ "${SKIP_TESTS:-}" != "1" ]; then
    echo "==> Running tests (SKIP_TESTS=1 to skip)"
    ( set -a; [ ! -f .env ] || . ./.env; set +a; unset DEV_AUTH_BYPASS; cargo test --locked --quiet ) || die "tests failed; not deploying"
  fi
  echo "==> Building $ZIP"
  docker build --platform linux/arm64 --target package --output "$(dirname "$ZIP")" .
fi

TMP="$(mktemp -d)"; chmod 700 "$TMP"
trap 'rm -rf "$TMP"' EXIT

if [ "$MODE" = "--code-only" ]; then
  # Exactly the settings the live version uses; no settings file needed.
  LIVE_SETTINGS="$(aws lambda get-function-configuration --function-name "$NAME" --qualifier live --query Environment.Variables.SETTINGS_PARAMETER --output text)"
  PV="${LIVE_SETTINGS##*:}"
  [[ "$PV" =~ ^[0-9]+$ ]] || die "could not tell which settings the live version uses ($LIVE_SETTINGS)"
  URL="$(aws lambda get-function-url-config --function-name "$NAME" --qualifier live --query FunctionUrl --output text | sed 's:/*$::')"
  [ -z "${GITHUB_ACTIONS:-}" ] || echo "::add-mask::$URL"
else
# ---- First deploy: role, logs, function and address ----
ROLE="$NAME-lambda"
if ! aws iam get-role --role-name "$ROLE" >/dev/null 2>&1; then
  echo "==> Creating role $ROLE"
  aws iam create-role --role-name "$ROLE" --assume-role-policy-document \
    '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"lambda.amazonaws.com"},"Action":"sts:AssumeRole"}]}' >/dev/null
fi
aws iam put-role-policy --role-name "$ROLE" --policy-name app --policy-document "$(jq -n \
  --arg param "arn:aws:ssm:$AWS_REGION:$ACCOUNT:parameter$PARAM" \
  --arg logs "arn:aws:logs:$AWS_REGION:$ACCOUNT:log-group:/aws/lambda/$NAME:*" \
  '{Version:"2012-10-17",Statement:[
    {Effect:"Allow",Action:"ssm:GetParameter",Resource:$param},
    {Effect:"Allow",Action:["logs:CreateLogStream","logs:PutLogEvents"],Resource:$logs}]}')"

if [ "$(aws logs describe-log-groups --log-group-name-prefix "$LOG_GROUP" --query "length(logGroups[?logGroupName=='$LOG_GROUP'])" --output text)" = "0" ]; then
  aws logs create-log-group --log-group-name "$LOG_GROUP"
fi
aws logs put-retention-policy --log-group-name "$LOG_GROUP" --retention-in-days 7

if [ -z "$EXISTS" ]; then
  echo "==> Creating function $NAME"
  # A new role takes a few seconds before Lambda may use it.
  for try in 1 2 3 4 5 6 7 8; do
    if aws lambda create-function --function-name "$NAME" --runtime provided.al2023 --architectures arm64 \
      --handler bootstrap --role "arn:aws:iam::$ACCOUNT:role/$ROLE" --zip-file "fileb://$ZIP" \
      --memory-size 512 --timeout 300 >/dev/null 2>"$TMP/err"; then break; fi
    grep -q 'cannot be assumed' "$TMP/err" && [ "$try" -lt 8 ] || { cat "$TMP/err" >&2; die "could not create the function"; }
    sleep 4
  done
  aws lambda wait function-active-v2 --function-name "$NAME"
fi

# Each of these is checked on its own, so a deploy that stopped halfway can be run again.
if ! aws lambda get-alias --function-name "$NAME" --name live >/dev/null 2>&1; then
  V="$(aws lambda publish-version --function-name "$NAME" --query Version --output text)"
  aws lambda create-alias --function-name "$NAME" --name live --function-version "$V" >/dev/null
fi
if ! aws lambda get-function-url-config --function-name "$NAME" --qualifier live >/dev/null 2>&1; then
  aws lambda create-function-url-config --function-name "$NAME" --qualifier live --auth-type NONE >/dev/null
fi
# Anyone may open the address (the app itself requires your passkey). The second
# permission only covers calls that come through the address, never direct ones.
POLICY="$(aws lambda get-policy --function-name "$NAME" --qualifier live --query Policy --output text 2>/dev/null || true)"
case "$POLICY" in *'"public-url"'*) ;; *)
  aws lambda add-permission --function-name "$NAME" --qualifier live --statement-id public-url \
    --action lambda:InvokeFunctionUrl --principal '*' --function-url-auth-type NONE >/dev/null ;;
esac
case "$POLICY" in *'"public-url-invoke"'*) ;; *)
  aws lambda add-permission --function-name "$NAME" --qualifier live --statement-id public-url-invoke \
    --action lambda:InvokeFunction --principal '*' --invoked-via-function-url >/dev/null ;;
esac
# A ceiling on how much could ever run at once. New AWS accounts have a low quota and can't reserve any.
aws lambda put-function-concurrency --function-name "$NAME" --reserved-concurrent-executions 5 >/dev/null 2>&1 \
  || echo "    note: could not cap concurrency at 5 (this account's quota is too low); the account quota is the cap"

URL="$(aws lambda get-function-url-config --function-name "$NAME" --qualifier live --query FunctionUrl --output text | sed 's:/*$::')"

# ---- Settings ----
if [ -z "$(value APP_URL)" ]; then
  { grep -vE '^APP_URL=' "$LOCAL_ENV" || true; printf 'APP_URL=%s\n' "$URL"; } > "$TMP/filled"
  cat "$TMP/filled" > "$LOCAL_ENV"
  echo "==> Filled in APP_URL=$URL in $LOCAL_ENV"
elif [ "$(value APP_URL)" != "$URL" ]; then
  echo "warning: APP_URL is $(value APP_URL) but this function is at $URL"
  echo "         Passkeys only work when APP_URL exactly matches the address in the browser."
fi
grep -vE '^[[:space:]]*(#|$)' "$LOCAL_ENV" > "$TMP/settings"
[ "$(wc -c < "$TMP/settings")" -le 4096 ] || die "$LOCAL_ENV is over 4 KB, the most a free parameter holds"
CURRENT="$(aws ssm get-parameter --name "$PARAM" --with-decryption --query Parameter.Value --output text 2>/dev/null || true)"
if [ "$CURRENT" != "$(cat "$TMP/settings")" ]; then
  echo "==> Settings -> Parameter Store ($PARAM, encrypted)"
  aws ssm put-parameter --name "$PARAM" --type SecureString --overwrite --value "file://$TMP/settings" >/dev/null
fi
PV="$(aws ssm get-parameter --name "$PARAM" --query Parameter.Version --output text)"
fi

# ---- New version, tested before it gets traffic ----
echo "==> Publishing a new version"
if [ "$MODE" != "--env-only" ]; then
  aws lambda update-function-code --function-name "$NAME" --zip-file "fileb://$ZIP" >/dev/null
  aws lambda wait function-updated-v2 --function-name "$NAME"
fi
# Each version names the exact settings it uses, so a rollback restores both.
aws lambda update-function-configuration --function-name "$NAME" --memory-size 512 --timeout 300 \
  --environment "Variables={APP_ENV=production,STATIC_DIR=/var/task/static,SETTINGS_PARAMETER=$PARAM:$PV}" >/dev/null
aws lambda wait function-updated-v2 --function-name "$NAME"
VERSION="$(aws lambda publish-version --function-name "$NAME" --query Version --output text)"
aws lambda wait published-version-active --function-name "$NAME" --qualifier "$VERSION"

# An anonymous visitor must be sent to sign-in, and refused by the API.
smoke() {
  aws lambda invoke --function-name "$NAME" --qualifier "$VERSION" --cli-binary-format raw-in-base64-out \
    --payload "file://deploy/smoke/$1.json" "$TMP/out" >/dev/null || return 1
  jq -r '"\(.statusCode) \(.headers.location // "")"' "$TMP/out"
}
OLD="$(aws lambda get-alias --function-name "$NAME" --name live --query FunctionVersion --output text)"
# A first visit to "/" goes to sign-in; the API answers 401.
HOME_REPLY="$(smoke home || true)"; API_REPLY="$(smoke overview || true)"
case "$HOME_REPLY" in "303 /login"*) ;; *) die "version $VERSION answered / with '$HOME_REPLY' (expected 303 /login). NOT switched; version $OLD is still live. Logs: aws logs tail $LOG_GROUP";; esac
case "$API_REPLY" in "401 "*) ;; *) die "version $VERSION answered the API with '$API_REPLY' (expected 401). NOT switched; version $OLD is still live.";; esac
aws lambda update-alias --function-name "$NAME" --name live --function-version "$VERSION" >/dev/null

echo
echo "Deployed: $URL (version $VERSION)"
echo "Health:   curl -s $URL/api/health"
[ -z "$EXISTS" ] || echo "Undo:     deploy/deploy.sh --rollback $OLD"
[ -n "$EXISTS" ] || echo "Next:     deploy/scheduler.sh   (daily sync), then open $URL/setup?token=YOUR_SETUP_TOKEN on your computer"

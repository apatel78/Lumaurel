#!/usr/bin/env bash
# Creates (or updates) the EventBridge schedule that syncs once a day.
#
#   deploy/scheduler.sh                                  # daily at 07:15 in APP_TIMEZONE
#   SCHEDULE="cron(15 7,19 * * ? *)" deploy/scheduler.sh   # twice a day instead
#   deploy/scheduler.sh --run                            # sync now (to test)
#
# The schedule calls the function directly with {"task":"sync"}. AWS IAM decides who
# may do that, so there's no shared secret, and the public address can't trigger it.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="${NAME:-lumaurel}"
LOCAL_ENV="${LOCAL_ENV:-deploy/production.env}"
die() { echo "error: $*" >&2; exit 1; }
for c in aws jq; do command -v "$c" >/dev/null || die "$c is not installed (brew install awscli jq)"; done
REGION="${REGION:-$(aws configure get region 2>/dev/null || true)}"
export AWS_REGION="${REGION:-us-east-1}" AWS_PAGER=""
EVENT='{"task":"sync"}'

if [ "${1:-}" = "--run" ]; then
  OUT="$(mktemp)"; trap 'rm -f "$OUT"' EXIT
  # One attempt: a retry after a slow reply would sync twice.
  FAILED="$(AWS_MAX_ATTEMPTS=1 aws lambda invoke --function-name "$NAME" --qualifier live --cli-read-timeout 310 \
    --cli-binary-format raw-in-base64-out --payload "$EVENT" --query FunctionError --output text "$OUT")"
  jq . "$OUT"
  [ "$FAILED" = "None" ] || die "the sync failed"
  exit 0
fi

[ -f "$LOCAL_ENV" ] || die "$LOCAL_ENV not found"
TZ_NAME="$({ grep -E '^APP_TIMEZONE=' "$LOCAL_ENV" || true; } | tail -n1 | cut -d= -f2-)"
TZ_NAME="${TZ_NAME:-America/New_York}"
SCHEDULE="${SCHEDULE:-cron(15 7 * * ? *)}"
ARN="$(aws lambda get-alias --function-name "$NAME" --name live --query AliasArn --output text)" || die "deploy the app first: deploy/deploy.sh"
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"

# A role that can start this one function and nothing else.
ROLE="$NAME-scheduler"
if ! aws iam get-role --role-name "$ROLE" >/dev/null 2>&1; then
  aws iam create-role --role-name "$ROLE" --assume-role-policy-document "$(jq -n --arg a "$ACCOUNT" \
    '{Version:"2012-10-17",Statement:[{Effect:"Allow",Principal:{Service:"scheduler.amazonaws.com"},Action:"sts:AssumeRole",Condition:{StringEquals:{"aws:SourceAccount":$a}}}]}')" >/dev/null
fi
aws iam put-role-policy --role-name "$ROLE" --policy-name invoke --policy-document "$(jq -n --arg f "$ARN" \
  '{Version:"2012-10-17",Statement:[{Effect:"Allow",Action:"lambda:InvokeFunction",Resource:$f}]}')"

TARGET="$(jq -n --arg arn "$ARN" --arg role "arn:aws:iam::$ACCOUNT:role/$ROLE" --arg input "$EVENT" \
  '{Arn:$arn,RoleArn:$role,Input:$input,RetryPolicy:{MaximumRetryAttempts:2,MaximumEventAgeInSeconds:3600}}')"
JOB="$NAME-daily-sync"
if aws scheduler get-schedule --name "$JOB" >/dev/null 2>&1; then VERB=update-schedule; else VERB=create-schedule; fi
# A new role takes a few seconds before the scheduler may use it.
for try in 1 2 3 4 5 6 7 8; do
  if ERR="$(aws scheduler "$VERB" --name "$JOB" --schedule-expression "$SCHEDULE" --schedule-expression-timezone "$TZ_NAME" \
    --flexible-time-window Mode=OFF --target "$TARGET" 2>&1 >/dev/null)"; then break; fi
  case "$ERR" in *"assume the role"*) [ "$try" -lt 8 ] || die "$ERR" ;; *) die "$ERR" ;; esac
  sleep 4
done
echo "Scheduled $JOB: $SCHEDULE ($TZ_NAME)"
echo "Test it now with: deploy/scheduler.sh --run"

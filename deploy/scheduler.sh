#!/usr/bin/env bash
# Creates (or updates) the EventBridge schedules: a sync once a day, and a catch-up three hours
# later that only asks the banks the daily one couldn't reach (and does nothing if there are none).
#
#   deploy/scheduler.sh                                  # daily around 3 AM in APP_TIMEZONE
#   SCHEDULE="cron(0 3,15 * * ? *)" deploy/scheduler.sh    # twice a day instead
#   CATCH_UP="cron(0 9 * * ? *)" deploy/scheduler.sh       # catch up at another time
#   deploy/scheduler.sh --run                            # sync now (to test)
#
# Deploy the app first: older code doesn't know the catch-up. Running this again is safe.
# The schedules call the function directly with {"task":"sync"}. AWS IAM decides who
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
  [ "$FAILED" = "None" ] && [ "$(jq -r .status "$OUT")" != error ] || die "the sync failed"
  exit 0
fi

[ -f "$LOCAL_ENV" ] || die "$LOCAL_ENV not found"
TZ_NAME="$({ grep -E '^APP_TIMEZONE=' "$LOCAL_ENV" || true; } | tail -n1 | cut -d= -f2-)"
TZ_NAME="${TZ_NAME:-America/New_York}"
ARN="$(aws lambda get-alias --function-name "$NAME" --name live --query AliasArn --output text)" || die "deploy the app first: deploy/deploy.sh"
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)"
# Banks' services are busiest on the hour, so each copy of the app gets a minute of its own (5 to 54), always the same.
MINUTE=$(( $(printf '%s' "$ACCOUNT$NAME" | cksum | cut -d' ' -f1) % 50 + 5 ))
# What's there already stays unless you ask for something else, apart from the old default of 3:00 exactly.
current() { aws scheduler get-schedule --name "$1" --query ScheduleExpression --output text 2>/dev/null || true; }
if [ -z "${SCHEDULE:-}" ]; then
  SCHEDULE="$(current "$NAME-daily-sync")"
  case "$SCHEDULE" in ""|None|"cron(0 3 * * ? *)") SCHEDULE="cron($MINUTE 3 * * ? *)" ;; esac
  CATCH_UP="${CATCH_UP:-$(current "$NAME-catch-up")}"
fi
# Three hours after the daily sync, or at 6 when that isn't one plain time a day.
if [ -z "${CATCH_UP:-}" ] || [ "$CATCH_UP" = None ]; then
  CATCH_UP="cron($MINUTE 6 * * ? *)"
  if [[ "$SCHEDULE" =~ ^cron\(([0-9]+)\ ([0-9]+)\ \*\ \*\ \?\ \*\)$ ]]; then
    CATCH_UP="cron(${BASH_REMATCH[1]} $(( (10#${BASH_REMATCH[2]} + 3) % 24 )) * * ? *)"
  fi
fi

# A role that can start this one function and nothing else.
ROLE="$NAME-scheduler"
if ! aws iam get-role --role-name "$ROLE" >/dev/null 2>&1; then
  aws iam create-role --role-name "$ROLE" --assume-role-policy-document "$(jq -n --arg a "$ACCOUNT" \
    '{Version:"2012-10-17",Statement:[{Effect:"Allow",Principal:{Service:"scheduler.amazonaws.com"},Action:"sts:AssumeRole",Condition:{StringEquals:{"aws:SourceAccount":$a}}}]}')" >/dev/null
fi
aws iam put-role-policy --role-name "$ROLE" --policy-name invoke --policy-document "$(jq -n --arg f "$ARN" \
  '{Version:"2012-10-17",Statement:[{Effect:"Allow",Action:"lambda:InvokeFunction",Resource:$f}]}')"

# schedule NAME WHEN EVENT
schedule() {
  local target verb try err
  target="$(jq -n --arg arn "$ARN" --arg role "arn:aws:iam::$ACCOUNT:role/$ROLE" --arg input "$3" \
    '{Arn:$arn,RoleArn:$role,Input:$input,RetryPolicy:{MaximumRetryAttempts:2,MaximumEventAgeInSeconds:3600}}')"
  if aws scheduler get-schedule --name "$1" >/dev/null 2>&1; then verb=update-schedule; else verb=create-schedule; fi
  # A new role takes a few seconds before the scheduler may use it.
  for try in 1 2 3 4 5 6 7 8; do
    if err="$(aws scheduler "$verb" --name "$1" --schedule-expression "$2" --schedule-expression-timezone "$TZ_NAME" \
      --flexible-time-window Mode=OFF --target "$target" 2>&1 >/dev/null)"; then break; fi
    case "$err" in *"assume the role"*) [ "$try" -lt 8 ] || die "$err" ;; *) die "$err" ;; esac
    sleep 4
  done
  echo "Scheduled $1: $2 ($TZ_NAME)"
}
schedule "$NAME-daily-sync" "$SCHEDULE" "$EVENT"
schedule "$NAME-catch-up" "$CATCH_UP" '{"task":"sync","only":"behind"}'
echo "Test it now with: deploy/scheduler.sh --run"

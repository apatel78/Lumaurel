#!/usr/bin/env bash
# Turns the app off if this AWS account's bill for the month goes over a limit,
# and keeps it off until you turn it back on.
#
#   deploy/killswitch.sh              # set up (default $1/month; LIMIT=5 for $5)
#   deploy/killswitch.sh --status     # is the app on or off?
#   deploy/killswitch.sh --stop       # turn it off now
#   deploy/killswitch.sh --restore    # turn it back on
#
# How: an AWS Budget for the whole account. When actual spend passes the limit,
# it notifies an SNS topic, which runs a tiny function that sets the app's
# concurrency to 0. Every request (and the daily sync) is then refused before
# the app runs, and refused requests are free.
#
# The catch: AWS updates billing data only a few times a day, so the switch
# trips a few hours after spend crosses the limit, not the moment it does.
# It also only stops this app; anything else in the account keeps running.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="${NAME:-lumaurel}"
LIMIT="${LIMIT:-1}"
KILL="$NAME-killswitch"
BUDGET="$NAME-stop-at-limit"
die() { echo "error: $*" >&2; exit 1; }
for c in aws jq zip; do command -v "$c" >/dev/null || die "$c is not installed"; done
REGION="${REGION:-$(aws configure get region 2>/dev/null || true)}"
export AWS_REGION="${REGION:-us-east-1}" AWS_PAGER=""
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)" || die "not signed in to AWS. Run: aws login"

reserved() { aws lambda get-function-concurrency --function-name "$NAME" --query ReservedConcurrentExecutions --output text 2>/dev/null || echo none; }

case "${1:-}" in
  --status)
    case "$(reserved)" in
      0) echo "OFF: the kill switch (or --stop) turned the app off. Turn it back on: deploy/killswitch.sh --restore" ;;
      *) echo "ON" ;;
    esac
    aws budgets describe-budget --account-id "$ACCOUNT" --budget-name "$BUDGET" \
      --query 'Budget.{limit:BudgetLimit.Amount,spent_this_month:CalculatedSpend.ActualSpend.Amount}' --output table 2>/dev/null \
      || echo "(kill switch not set up yet)"
    exit 0 ;;
  --stop)
    aws lambda put-function-concurrency --function-name "$NAME" --reserved-concurrent-executions 0 >/dev/null
    echo "App is OFF. Turn it back on: deploy/killswitch.sh --restore"
    exit 0 ;;
  --restore)
    # Prefer a ceiling of 5; accounts with the default quota of 10 can't reserve any, so remove the limit instead.
    aws lambda put-function-concurrency --function-name "$NAME" --reserved-concurrent-executions 5 >/dev/null 2>&1 \
      || aws lambda delete-function-concurrency --function-name "$NAME"
    echo "App is ON."
    echo "If spend is still over \$$LIMIT this month, the switch can trip again. Check: deploy/killswitch.sh --status"
    exit 0 ;;
  "") ;;
  *) die "unknown option $1" ;;
esac

[[ "$LIMIT" =~ ^[0-9]+(\.[0-9]+)?$ ]] || die "LIMIT must be a dollar amount, like 1 or 2.50"
aws lambda get-function --function-name "$NAME" >/dev/null 2>&1 || die "deploy the app first: deploy/deploy.sh"
TARGET_ARN="arn:aws:lambda:$AWS_REGION:$ACCOUNT:function:$NAME"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT

# ---- The topic the budget notifies (only AWS Budgets, for this account, may publish) ----
TOPIC="$(aws sns create-topic --name "$KILL" --query TopicArn --output text)"
aws sns set-topic-attributes --topic-arn "$TOPIC" --attribute-name Policy --attribute-value "$(jq -nc \
  --arg t "$TOPIC" --arg a "$ACCOUNT" \
  '{Version:"2012-10-17",Statement:[{Sid:"budgets",Effect:"Allow",Principal:{Service:"budgets.amazonaws.com"},Action:"SNS:Publish",Resource:$t,Condition:{StringEquals:{"aws:SourceAccount":$a}}}]}')"

# ---- The function that turns the app off (can do nothing else) ----
ROLE="$KILL"
if ! aws iam get-role --role-name "$ROLE" >/dev/null 2>&1; then
  aws iam create-role --role-name "$ROLE" --assume-role-policy-document \
    '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"lambda.amazonaws.com"},"Action":"sts:AssumeRole"}]}' >/dev/null
fi
aws iam put-role-policy --role-name "$ROLE" --policy-name stop-app --policy-document "$(jq -nc \
  --arg f "$TARGET_ARN" --arg logs "arn:aws:logs:$AWS_REGION:$ACCOUNT:log-group:/aws/lambda/$KILL:*" \
  '{Version:"2012-10-17",Statement:[
    {Effect:"Allow",Action:"lambda:PutFunctionConcurrency",Resource:$f},
    {Effect:"Allow",Action:["logs:CreateLogGroup","logs:CreateLogStream","logs:PutLogEvents"],Resource:$logs}]}')"

cat > "$TMP/index.py" <<'PY'
import json, os
import boto3

def handler(event, context):
    name = os.environ["TARGET"]
    boto3.client("lambda").put_function_concurrency(FunctionName=name, ReservedConcurrentExecutions=0)
    print(json.dumps({"stopped": name, "event": event}))
    return {"stopped": name}
PY
( cd "$TMP" && zip -q kill.zip index.py )

if aws lambda get-function --function-name "$KILL" >/dev/null 2>&1; then
  aws lambda update-function-code --function-name "$KILL" --zip-file "fileb://$TMP/kill.zip" >/dev/null
  aws lambda wait function-updated-v2 --function-name "$KILL"
  aws lambda update-function-configuration --function-name "$KILL" --environment "Variables={TARGET=$NAME}" >/dev/null
else
  echo "==> Creating $KILL"
  for try in 1 2 3 4 5 6 7 8; do
    if aws lambda create-function --function-name "$KILL" --runtime python3.13 --architectures arm64 \
      --handler index.handler --role "arn:aws:iam::$ACCOUNT:role/$ROLE" --zip-file "fileb://$TMP/kill.zip" \
      --timeout 30 --memory-size 128 --environment "Variables={TARGET=$NAME}" >/dev/null 2>"$TMP/err"; then break; fi
    grep -q 'cannot be assumed' "$TMP/err" && [ "$try" -lt 8 ] || { cat "$TMP/err" >&2; die "could not create $KILL"; }
    sleep 4
  done
fi
aws lambda wait function-active-v2 --function-name "$KILL"
KILL_ARN="$(aws lambda get-function --function-name "$KILL" --query Configuration.FunctionArn --output text)"
aws logs create-log-group --log-group-name "/aws/lambda/$KILL" 2>/dev/null || true
aws logs put-retention-policy --log-group-name "/aws/lambda/$KILL" --retention-in-days 30

if ! aws lambda get-policy --function-name "$KILL" --query Policy --output text 2>/dev/null | grep -q '"from-budget-topic"'; then
  aws lambda add-permission --function-name "$KILL" --statement-id from-budget-topic --action lambda:InvokeFunction \
    --principal sns.amazonaws.com --source-arn "$TOPIC" >/dev/null
fi
if ! aws sns list-subscriptions-by-topic --topic-arn "$TOPIC" --query 'Subscriptions[].Endpoint' --output text | grep -q "$KILL_ARN"; then
  aws sns subscribe --topic-arn "$TOPIC" --protocol lambda --notification-endpoint "$KILL_ARN" >/dev/null
fi

# ---- The budget: whole account, this month's actual spend ----
aws budgets delete-budget --account-id "$ACCOUNT" --budget-name "$BUDGET" >/dev/null 2>&1 || true
aws budgets create-budget --account-id "$ACCOUNT" \
  --budget "$(jq -nc --arg b "$BUDGET" --arg l "$LIMIT" '{BudgetName:$b,BudgetType:"COST",TimeUnit:"MONTHLY",BudgetLimit:{Amount:$l,Unit:"USD"}}')" \
  --notifications-with-subscribers "$(jq -nc --arg t "$TOPIC" \
    '[{Notification:{NotificationType:"ACTUAL",ComparisonOperator:"GREATER_THAN",Threshold:100,ThresholdType:"PERCENTAGE"},Subscribers:[{SubscriptionType:"SNS",Address:$t}]}]')"

echo
echo "Kill switch on: if this account's actual spend this month passes \$$LIMIT, $NAME turns off"
echo "(within a few hours; AWS billing data lags) and stays off until: deploy/killswitch.sh --restore"
echo "Check any time: deploy/killswitch.sh --status"

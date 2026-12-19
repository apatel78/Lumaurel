#!/usr/bin/env bash
# One-time setup so every push to main deploys itself from GitHub Actions.
#
#   deploy/github-deploy.sh          # set up (run once, from your computer, signed in to AWS and gh)
#   deploy/github-deploy.sh --off    # stop automatic deploys (deletes the role GitHub uses)
#
# No AWS keys are stored in GitHub. GitHub proves which repo, branch and
# environment a workflow runs in (OpenID Connect), and AWS hands that run
# short-lived credentials for one role. The role trusts only this repo's
# "production" environment, which only the main branch may use, and it can do
# one thing: put new code on this app (deploy.sh --code-only). It can't read
# your settings, change permissions, or touch anything else in the account.
#
# Needs: the app deployed once (deploy/deploy.sh), the AWS CLI signed in,
# and the GitHub CLI (gh) signed in with admin rights on the repo.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="${NAME:-lumaurel}"
ROLE="$NAME-github-deploy"
ENVIRONMENT=production
ISSUER=token.actions.githubusercontent.com
die() { echo "error: $*" >&2; exit 1; }
for c in aws jq gh; do command -v "$c" >/dev/null || die "$c is not installed"; done
REGION="${REGION:-$(aws configure get region 2>/dev/null || true)}"
export AWS_REGION="${REGION:-us-east-1}" AWS_PAGER=""
ACCOUNT="$(aws sts get-caller-identity --query Account --output text)" || die "not signed in to AWS. Run: aws login"
REPO="${REPO:-$(gh repo view --json nameWithOwner -q .nameWithOwner)}" || die "run this inside the GitHub repo (and gh auth login)"

if [ "${1:-}" = "--off" ]; then
  aws iam delete-role-policy --role-name "$ROLE" --policy-name deploy-code 2>/dev/null || true
  aws iam delete-role --role-name "$ROLE" 2>/dev/null || true
  gh secret delete AWS_DEPLOY_ROLE_ARN --env "$ENVIRONMENT" --repo "$REPO" 2>/dev/null || true
  echo "Automatic deploys are off: GitHub can no longer sign in to AWS. (deploy/deploy.sh still works from your computer.)"
  exit 0
fi
[ -z "${1:-}" ] || die "unknown option $1"
aws lambda get-function --function-name "$NAME" >/dev/null 2>&1 || die "deploy the app once first: deploy/deploy.sh"

# ---- AWS: trust GitHub's sign-in (once per account) ----
PROVIDER="arn:aws:iam::$ACCOUNT:oidc-provider/$ISSUER"
if ! aws iam get-open-id-connect-provider --open-id-connect-provider-arn "$PROVIDER" >/dev/null 2>&1; then
  echo "==> Adding GitHub as a sign-in provider"
  aws iam create-open-id-connect-provider --url "https://$ISSUER" --client-id-list sts.amazonaws.com >/dev/null
fi

# ---- AWS: the role, usable only by this repo's production environment ----
# GitHub names the repo in its sign-in token either by name ("repo:owner/name") or, for repos
# using immutable subjects, by name and permanent IDs ("repo:owner@id/name@id"). Ask which.
PREFIX="$(gh api "repos/$REPO/actions/oidc/customization/sub" -q '.sub_claim_prefix // empty' 2>/dev/null || true)"
PREFIX="${PREFIX:-repo:$REPO}"
TRUST="$(jq -nc --arg p "$PROVIDER" --arg sub "$PREFIX:environment:$ENVIRONMENT" '{Version:"2012-10-17",Statement:[{
  Effect:"Allow",Principal:{Federated:$p},Action:"sts:AssumeRoleWithWebIdentity",
  Condition:{StringEquals:{"token.actions.githubusercontent.com:aud":"sts.amazonaws.com","token.actions.githubusercontent.com:sub":$sub}}}]}')"
if aws iam get-role --role-name "$ROLE" >/dev/null 2>&1; then
  aws iam update-assume-role-policy --role-name "$ROLE" --policy-document "$TRUST"
else
  echo "==> Creating role $ROLE"
  aws iam create-role --role-name "$ROLE" --max-session-duration 3600 --assume-role-policy-document "$TRUST" \
    --description "GitHub Actions ($REPO, $ENVIRONMENT): deploy new code to $NAME" >/dev/null
fi
FN="arn:aws:lambda:$AWS_REGION:$ACCOUNT:function:$NAME"
aws iam put-role-policy --role-name "$ROLE" --policy-name deploy-code --policy-document "$(jq -nc --arg fn "$FN" '{Version:"2012-10-17",Statement:[{
  Effect:"Allow",
  Action:["lambda:GetFunction","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetFunctionUrlConfig",
          "lambda:UpdateFunctionCode","lambda:UpdateFunctionConfiguration","lambda:PublishVersion",
          "lambda:GetAlias","lambda:UpdateAlias","lambda:InvokeFunction"],
  Resource:[$fn,($fn + ":*")]}]}')"
ROLE_ARN="arn:aws:iam::$ACCOUNT:role/$ROLE"

# ---- GitHub: a production environment only main can deploy to, holding the role's address ----
echo "==> GitHub environment \"$ENVIRONMENT\" (main only) on $REPO"
gh api -X PUT "repos/$REPO/environments/$ENVIRONMENT" --input - >/dev/null <<JSON
{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}
JSON
if ! gh api "repos/$REPO/environments/$ENVIRONMENT/deployment-branch-policies" -q '.branch_policies[].name' | grep -qx main; then
  gh api -X POST "repos/$REPO/environments/$ENVIRONMENT/deployment-branch-policies" -f name=main -f type=branch >/dev/null
fi
gh secret set AWS_DEPLOY_ROLE_ARN --env "$ENVIRONMENT" --repo "$REPO" --body "$ROLE_ARN"
gh variable set AWS_REGION --env "$ENVIRONMENT" --repo "$REPO" --body "$AWS_REGION"

echo
echo "Automatic deploys are on: every push to main that passes CI deploys itself."
echo "Watch them under the repo's Actions tab. Turn off: deploy/github-deploy.sh --off"

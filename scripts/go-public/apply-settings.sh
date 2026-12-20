#!/usr/bin/env bash
# Apply SealPilot's public-repository settings with the GitHub API. Run by the owner AFTER the repository
# has been made public (rulesets, secret scanning and private vulnerability reporting are free only then).
# Never changes visibility, never pushes. Safe to run again: every step is idempotent.
#
#   scripts/go-public/apply-settings.sh --dry-run          print every API call (and payload) it would make
#   scripts/go-public/apply-settings.sh                    apply them
#
# Environment (all optional):
#   REPO               owner/name (default: beyond009/sealpilot)
#   BRANCH             protected branch (default: main)
#   REQUIRED_CHECKS    space-separated required status checks (default: "web rust demo dco")
#   REQUIRED_APPROVALS approving reviews a pull request needs (default: 0; a solo maintainer cannot approve
#                      their own pull requests, so raise it when there is a second maintainer)
#   ADMIN_BYPASS       none | pull_request (default: none). pull_request lets repository admins merge a
#                      pull request without waiting for the checks; nobody can push to the branch directly.
#   HEARTBEAT_URL      if set, stored as the Actions secret HEARTBEAT_URL (never printed, never written to disk)
#
# Needs gh (logged in as an admin of REPO) and python3.
set -euo pipefail

REPO=${REPO:-beyond009/sealpilot}
BRANCH=${BRANCH:-main}
REQUIRED_CHECKS=${REQUIRED_CHECKS:-web rust demo dco}
REQUIRED_APPROVALS=${REQUIRED_APPROVALS:-0}
ADMIN_BYPASS=${ADMIN_BYPASS:-none}
RULESET_NAME="${BRANCH} protection"
DRY_RUN=0

case ${1:-} in
  --dry-run) DRY_RUN=1 ;;
  "") ;;
  -h | --help) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
  *) echo "unknown argument: $1 (use --dry-run or nothing)" >&2; exit 2 ;;
esac

log() { printf '\033[1;34m==>\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[[ $REPO =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || die "REPO must be owner/name"
[[ $REQUIRED_APPROVALS =~ ^[0-9]$ ]] || die "REQUIRED_APPROVALS must be 0-9"
[[ $ADMIN_BYPASS == none || $ADMIN_BYPASS == pull_request ]] || die "ADMIN_BYPASS must be none or pull_request"
command -v python3 >/dev/null || die "python3 is needed"
if ((DRY_RUN)); then
  command -v gh >/dev/null || log "gh is not installed; fine for a dry run"
else
  command -v gh >/dev/null || die "gh is not installed"
  gh auth status >/dev/null 2>&1 || die "gh is not logged in (gh auth login)"
fi

# api METHOD PATH [JSON]: one GitHub API call; in a dry run, print it instead.
api() {
  local method=$1 path=$2 body=${3:-}
  if ((DRY_RUN)); then
    printf '  %-6s /%s\n' "$method" "$path"
    [[ -z $body ]] || printf '%s\n' "$body" | python3 -I -c 'import json,sys; print("\n".join("         " + l for l in json.dumps(json.load(sys.stdin), indent=2).splitlines()))'
    return 0
  fi
  if [[ -n $body ]]; then
    printf '%s' "$body" | gh api -X "$method" -H 'Accept: application/vnd.github+json' "$path" --input - >/dev/null
  else
    gh api -X "$method" -H 'Accept: application/vnd.github+json' "$path" >/dev/null
  fi
}

# 0. The repository must already be public: this script does not change visibility.
if ((DRY_RUN)); then
  log "dry run for $REPO (nothing is changed)"
else
  vis=$(gh api "repos/$REPO" --jq .visibility) || die "cannot read $REPO"
  [[ $vis == public ]] || die "$REPO is $vis. Make it public first (Settings → General → Danger zone), then rerun."
  log "applying public-repository settings to $REPO"
fi

# 1. Merge settings: squash or rebase only (linear history), delete branches after merge.
log "1. merge settings"
api PATCH "repos/$REPO" '{"allow_merge_commit": false, "allow_squash_merge": true, "allow_rebase_merge": true,
  "delete_branch_on_merge": true, "allow_auto_merge": true, "has_wiki": false}'

# 2. Ruleset on the branch: pull requests required, required checks, no force-push or deletion, linear history.
log "2. ruleset \"$RULESET_NAME\" on $BRANCH"
ruleset=$(RULESET_NAME="$RULESET_NAME" BRANCH="$BRANCH" REQUIRED_CHECKS="$REQUIRED_CHECKS" \
  REQUIRED_APPROVALS="$REQUIRED_APPROVALS" ADMIN_BYPASS="$ADMIN_BYPASS" python3 -I -c '
import json, os
checks = [{"context": c, "integration_id": 15368} for c in os.environ["REQUIRED_CHECKS"].split()]  # 15368: GitHub Actions
bypass = []
if os.environ["ADMIN_BYPASS"] == "pull_request":
    bypass = [{"actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "pull_request"}]  # 5: admin
print(json.dumps({
    "name": os.environ["RULESET_NAME"],
    "target": "branch",
    "enforcement": "active",
    "bypass_actors": bypass,
    "conditions": {"ref_name": {"include": ["refs/heads/" + os.environ["BRANCH"]], "exclude": []}},
    "rules": [
        {"type": "deletion"},
        {"type": "non_fast_forward"},
        {"type": "required_linear_history"},
        {"type": "pull_request", "parameters": {
            "required_approving_review_count": int(os.environ["REQUIRED_APPROVALS"]),
            "dismiss_stale_reviews_on_push": True,
            "require_code_owner_review": False,
            "require_last_push_approval": False,
            "required_review_thread_resolution": True,
            "allowed_merge_methods": ["squash", "rebase"]}},
        {"type": "required_status_checks", "parameters": {
            "strict_required_status_checks_policy": False,
            "required_status_checks": checks}},
    ],
}))')
existing=
if ((!DRY_RUN)); then
  existing=$(gh api "repos/$REPO/rulesets" --jq ".[] | select(.name == \"$RULESET_NAME\") | .id" | head -n 1)
fi
if [[ -n $existing ]]; then
  api PUT "repos/$REPO/rulesets/$existing" "$ruleset"
else
  api POST "repos/$REPO/rulesets" "$ruleset"
fi

# 3. Code security: secret scanning with push protection, Dependabot alerts and security updates,
#    private vulnerability reporting (SECURITY.md and CODE_OF_CONDUCT.md point reporters there).
log "3. secret scanning, push protection, Dependabot, private vulnerability reporting"
api PATCH "repos/$REPO" '{"security_and_analysis": {
  "secret_scanning": {"status": "enabled"},
  "secret_scanning_push_protection": {"status": "enabled"}}}'
api PUT "repos/$REPO/vulnerability-alerts"
api PUT "repos/$REPO/automated-security-fixes"
api PUT "repos/$REPO/private-vulnerability-reporting"

# 4. Actions: read-only default token that cannot approve pull requests; actions must be pinned to a full SHA;
#    workflows from first-time contributors' forks wait for approval.
log "4. Actions policy"
api PUT "repos/$REPO/actions/permissions" '{"enabled": true, "allowed_actions": "all", "sha_pinning_required": true}'
api PUT "repos/$REPO/actions/permissions/workflow" '{"default_workflow_permissions": "read", "can_approve_pull_request_reviews": false}'
api PUT "repos/$REPO/actions/permissions/fork-pr-contributor-approval" '{"approval_policy": "first_time_contributors"}'

# 5. The heartbeat URL, only if the owner passed it in the environment. A secret, so Actions masks it in logs.
if [[ -n ${HEARTBEAT_URL:-} ]]; then
  [[ $HEARTBEAT_URL == https://* ]] || die "HEARTBEAT_URL must start with https://"
  log "5. Actions secret HEARTBEAT_URL (value from the environment, not shown)"
  if ((DRY_RUN)); then
    printf '  gh secret set HEARTBEAT_URL --repo %s   (value on stdin)\n' "$REPO"
  else
    printf '%s' "$HEARTBEAT_URL" | gh secret set HEARTBEAT_URL --repo "$REPO" >/dev/null
  fi
else
  log "5. HEARTBEAT_URL not set in the environment: secret left as it is"
fi

# 6. Read back what matters.
if ((DRY_RUN)); then
  log "dry run done; rerun without --dry-run to apply"
  exit 0
fi
log "6. check"
gh api "repos/$REPO" --jq '"visibility: \(.visibility)\nsecret scanning: \(.security_and_analysis.secret_scanning.status)\npush protection: \(.security_and_analysis.secret_scanning_push_protection.status)\nmerge commits allowed: \(.allow_merge_commit)"'
gh api "repos/$REPO/private-vulnerability-reporting" --jq '"private vulnerability reporting: \(.enabled)"'
gh api "repos/$REPO/rulesets" --jq '.[] | "ruleset: \(.name) (\(.enforcement))"'
if gh api "repos/$REPO/vulnerability-alerts" >/dev/null 2>&1; then echo "dependabot alerts: enabled"; else echo "dependabot alerts: NOT enabled"; fi
log "done"

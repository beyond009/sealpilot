#!/usr/bin/env bash
# Pre-commit guard: refuse a commit whose added lines look like a secret, or contain a word
# from a private denylist kept OUTSIDE the repository (path in $SEALPILOT_DENYLIST, one literal per line).
set -euo pipefail
# Lock files are generated and full of integrity hashes: they are not scanned.
added=$(git diff --cached -U0 --no-color -- . ':(exclude)Cargo.lock' ':(exclude)**/package-lock.json' | grep -E '^\+' | grep -vE '^\+\+\+ ' || true)
[ -z "$added" ] && exit 0
fail=0
patterns=(
  '-----BEGIN [A-Z ]*PRIVATE KEY-----'
  'AKIA[0-9A-Z]{16}'
  'ghp_[A-Za-z0-9]{36}'
  'xox[abpr]-[A-Za-z0-9-]{10,}'
  '[0-9]{8,10}:AA[0-9A-Za-z_-]{33}'            # Telegram bot token
  'discord(app)?\.com/api/webhooks/[0-9]+/[A-Za-z0-9_-]{20,}'
  'qyapi\.weixin\.qq\.com/cgi-bin/webhook/send\?key=[0-9a-f-]{20,}'
  '\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b.*(key|secret|token)'
)
for p in "${patterns[@]}"; do
  if grep -qiE -- "$p" <<<"$added"; then echo "check-leaks: added lines match a secret pattern: $p"; fail=1; fi
done
# Binance-style keys: 64 mixed-case alphanumerics (plain lowercase hex, e.g. a hash in a test, is allowed).
if grep -oE '\b[A-Za-z0-9]{64}\b' <<<"$added" | grep -vE '^[0-9a-f]{64}$' >/dev/null; then
  echo "check-leaks: added lines contain a 64-character key-like token"; fail=1
fi
if [ -n "${SEALPILOT_DENYLIST:-}" ] && [ -f "$SEALPILOT_DENYLIST" ]; then
  while IFS= read -r w; do
    [ -z "$w" ] || [ "${w:0:1}" = "#" ] && continue
    if grep -qiF -- "$w" <<<"$added"; then echo "check-leaks: added lines contain a denylisted word (see \$SEALPILOT_DENYLIST)"; fail=1; break; fi
  done < "$SEALPILOT_DENYLIST"
fi
[ $fail = 0 ] || { echo "commit refused; fix the lines above or commit with care"; exit 1; }

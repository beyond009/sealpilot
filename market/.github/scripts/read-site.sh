#!/usr/bin/env bash
# read-site.sh <dir> <file>...: copy the published marketplace files from the
# root of main (the source of truth: index.json, revoked.json and their
# .minisig) into <dir>, through the API with the job's token (works whether or
# not the repository is public). Exit 2 if any of them is not published yet.
set -euo pipefail
dir=$1; shift
mkdir -p "$dir"
missing=0
for f in "$@"; do
    if ! gh api -H "Accept: application/vnd.github.raw" "repos/$GITHUB_REPOSITORY/contents/$f?ref=main" > "$dir/$f" 2> "$RUNNER_TEMP/read-site.err"; then
        if grep -q 'HTTP 404' "$RUNNER_TEMP/read-site.err"; then
            rm -f "$dir/$f"; missing=1
        else
            cat "$RUNNER_TEMP/read-site.err" >&2
            echo "::error::reading $f from main failed"; exit 1
        fi
    fi
done
(( missing == 0 )) || exit 2

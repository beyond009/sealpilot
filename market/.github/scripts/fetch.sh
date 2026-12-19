#!/usr/bin/env bash
# fetch.sh <repo> <commit> <dest>: `sp-plugin fetch`, plus read access to this
# repository's own git data when it is private (plugin sources may live on a
# branch of it while the marketplace is not public).
#
# With GH_FETCH_TOKEN set (the job's read-only github.token), git gets an
# Authorization header for https://github.com/$GITHUB_REPOSITORY only, through
# GIT_CONFIG_* variables of this process: nothing is written to disk and other
# repositories are fetched anonymously. Only git runs here (sp-plugin fetch
# disables hooks); plugin code never runs on the host.
set -euo pipefail
repo=$1 commit=$2 dest=$3
if [[ -n "${GH_FETCH_TOKEN:-}" && -n "${GITHUB_REPOSITORY:-}" ]]; then
    auth=$(printf 'x-access-token:%s' "$GH_FETCH_TOKEN" | base64 -w0)
    echo "::add-mask::$auth"
    export GIT_CONFIG_COUNT=1
    export GIT_CONFIG_KEY_0="http.https://github.com/$GITHUB_REPOSITORY.extraheader"
    export GIT_CONFIG_VALUE_0="AUTHORIZATION: basic $auth"
fi
unset GH_FETCH_TOKEN
exec sp-plugin fetch "$repo" "$commit" "$dest"

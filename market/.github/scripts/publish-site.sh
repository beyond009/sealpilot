#!/usr/bin/env bash
# publish-site.sh <dir> <file>...: commit the signed files from <dir> to the
# root of main and push, with the write deploy key in $INDEX_DEPLOY_KEY (an
# environment secret that only main can use). A deploy key, not github.token:
# branch rules can let exactly this key through without letting every
# workflow push to main.
#
# The app reads them from
#   https://raw.githubusercontent.com/<owner>/<repo>/main/<file>
# once the repository is public (DEFAULT_INDEX_URL in SealPilot).
set -euo pipefail
dir=$1; shift
[[ -n "${INDEX_DEPLOY_KEY:-}" ]] || { echo "::error::the environment has no INDEX_DEPLOY_KEY secret"; exit 1; }
umask 077
ssh_dir="$RUNNER_TEMP/publish-ssh"
mkdir -p "$ssh_dir"
trap 'find "$ssh_dir" -type f -exec shred -u {} + 2>/dev/null; rm -rf "$ssh_dir"' EXIT
printf '%s\n' "$INDEX_DEPLOY_KEY" > "$ssh_dir/key"
unset INDEX_DEPLOY_KEY
# github.com's published host key (docs: "GitHub's SSH key fingerprints").
echo 'github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl' > "$ssh_dir/known_hosts"
export GIT_SSH_COMMAND="ssh -i $ssh_dir/key -o IdentitiesOnly=yes -o UserKnownHostsFile=$ssh_dir/known_hosts -o StrictHostKeyChecking=yes"
umask 022
pub="$RUNNER_TEMP/publish-repo"
rm -rf "$pub"
git clone -q --depth 20 --branch main "git@github.com:$GITHUB_REPOSITORY.git" "$pub"
for attempt in 1 2 3; do
    for f in "$@"; do cp "$dir/$f" "$pub/$f"; done
    git -C "$pub" add -- "$@"
    if git -C "$pub" diff --cached --quiet; then
        echo "nothing changed"; exit 0
    fi
    git -C "$pub" -c user.name="sealpilot-marketplace[bot]" -c user.email="noreply@sealpilot.invalid" \
        commit -q -m "publish: ${*} (run ${GITHUB_RUN_ID:-local})"
    if git -C "$pub" push -q origin HEAD:main; then
        git -C "$pub" log -1 --format='published %H'
        exit 0
    fi
    echo "push refused (attempt $attempt); main moved, retrying on top of it"
    git -C "$pub" fetch -q --depth 20 origin main
    git -C "$pub" reset -q --hard origin/main
done
echo "::error::could not push the published files to main"
exit 1

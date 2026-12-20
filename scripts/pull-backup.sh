#!/usr/bin/env bash
# Pull mode: run on YOUR OWN machine to copy the newest encrypted SealPilot backup off the server over ssh.
#
#   scripts/pull-backup.sh <ssh-host> [remote-dir] [local-dir]
#
#   ssh-host    an ssh destination you can log in to (user@host or an alias from ~/.ssh/config)
#   remote-dir  the server's backup folder (default /var/lib/sealpilot/data/backups,
#               i.e. SEALPILOT_BACKUP_DIR or <data dir>/backups)
#   local-dir   where copies go (default ~/sealpilot-backups)
#
# The server only writes files encrypted to your age public key, so this copies ciphertext: only the age
# identity on your machine can open it. Each file is checked against its sidecar (<file>.json: size and
# sha256) after the copy. A file already copied is skipped. The newest PULL_KEEP copies are kept (default 30).
#
# Check a copy without touching any database:
#   sealpilot restore --verify-only --from ~/sealpilot-backups/<file> --identity ~/.config/sealpilot/backup-key.txt
#
# Cron example (daily at 06:15):
#   15 6 * * *  /path/to/sealpilot/scripts/pull-backup.sh my-server >>"$HOME/sealpilot-backups/pull.log" 2>&1
set -euo pipefail

usage() {
  sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
}

[[ $# -ge 1 && $1 != -h && $1 != --help ]] || usage
host=$1
remote_dir=${2:-/var/lib/sealpilot/data/backups}
local_dir=${3:-$HOME/sealpilot-backups}
keep=${PULL_KEEP:-30}
ssh_cmd=${PULL_SSH:-ssh}

# Only names SealPilot writes; nothing from the server reaches a shell unquoted.
name_re='^sealpilot-[0-9]{8}T[0-9]{6}Z\.sp-backup\.age$'

newest=$($ssh_cmd "$host" "ls -1 -- $(printf %q "$remote_dir")" 2>/dev/null \
  | grep -E "$name_re" | sort | tail -n 1 || true)
if [[ -z $newest ]]; then
  echo "no backup found in $host:$remote_dir (is the daily backup on, or has 'sealpilot backup' run?)" >&2
  exit 1
fi

mkdir -p "$local_dir"
chmod 700 "$local_dir"
dest=$local_dir/$newest

sha256_of() {
  if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

# Reads a field of the sidecar without jq: "sha256": "…" / "size": 123.
field() {
  sed -n "s/^[[:space:]]*\"$2\":[[:space:]]*\"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}[[:space:]]*$/\1/p" "$1" | head -n 1
}

check() {
  local f=$1 side=$1.json
  [[ -f $f && -f $side ]] || return 1
  local want_sha want_size got_size
  want_sha=$(field "$side" sha256)
  want_size=$(field "$side" size)
  got_size=$(wc -c <"$f" | tr -d ' ')
  [[ -n $want_sha && $got_size == "$want_size" && $(sha256_of "$f") == "$want_sha" ]]
}

if check "$dest"; then
  echo "already have $newest"
else
  tmp=$(mktemp -d "$local_dir/.pull.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  for f in "$newest" "$newest.json"; do
    $ssh_cmd "$host" "cat -- $(printf %q "$remote_dir/$f")" >"$tmp/$f"
  done
  if ! check "$tmp/$newest"; then
    echo "copied $newest but it does not match its sidecar (size or sha256): not kept" >&2
    exit 1
  fi
  chmod 600 "$tmp/$newest" "$tmp/$newest.json"
  mv "$tmp/$newest.json" "$dest.json"
  mv "$tmp/$newest" "$dest"
  echo "copied $newest ($(wc -c <"$dest" | tr -d ' ') bytes, sha256 ok) to $local_dir"
fi

# Keep the newest $keep copies here.
# (Portable to macOS: bash 3.2 and BSD head.) The names matched by $name_re are plain
# ASCII with no spaces, so ls | grep is safe here.
# shellcheck disable=SC2010
total=$(ls -1 "$local_dir" | grep -cE "$name_re" || true)
if (( total > keep )); then
  # shellcheck disable=SC2010
  ls -1 "$local_dir" | grep -E "$name_re" | sort | head -n "$((total - keep))" | while IFS= read -r f; do
    rm -f -- "$local_dir/$f" "$local_dir/$f.json"
    echo "removed old copy $f"
  done
fi

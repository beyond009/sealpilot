#!/bin/sh
# Container entrypoint: never run the server as root.
#
# Started as root (the image default), it makes sure the data folder and the folder of the master key file belong
# to the sealpilot user, then drops to that user and execs the command. Volumes on Railway, and fresh bind mounts
# with Docker, arrive owned by root; files a root `docker exec` left behind are fixed on the next start too.
# Started as any other user (`docker run --user`, compose `user:`), it changes nothing and execs the command.
set -eu

user=sealpilot

if [ "$(id -u)" != 0 ]; then
    exec "$@"
fi

uid=$(id -u "$user")
gid=$(id -g "$user")

# Only what is not ours yet, so a large data folder costs one quick scan. -h: change a link itself, never what it
# points to. lost+found on a fresh volume is left to root.
own() {
    dir=$1
    mkdir -p "$dir"
    if find "$dir" -path "$dir/lost+found" -prune -o \( ! -uid "$uid" -o ! -gid "$gid" \) -print -quit | grep -q .; then
        echo "entrypoint: giving $dir to $user ($uid:$gid)" >&2
        find "$dir" -path "$dir/lost+found" -prune -o \( ! -uid "$uid" -o ! -gid "$gid" \) -exec chown -h "$uid:$gid" {} +
    fi
}

own "${SEALPILOT_DATA_DIR:-/app/data}"
key_file=${SEALPILOT_MASTER_KEY_FILE:-/app/secrets/master.key}
own "$(dirname "$key_file")"
backup_dir=${SEALPILOT_BACKUP_DIR:-}
if [ -n "$backup_dir" ]; then
    own "$backup_dir"
fi

exec setpriv --reuid="$uid" --regid="$gid" --init-groups --inh-caps=-all --no-new-privs -- "$@"

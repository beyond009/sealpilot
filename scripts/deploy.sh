#!/usr/bin/env bash
# One-command deploy of SealPilot to your own server over ssh. See docs/deploy.md.
#
#   DEPLOY_HOST=your-server scripts/deploy.sh [--dry-run] --release <tag>   deploy a published GitHub Release
#   DEPLOY_HOST=your-server scripts/deploy.sh [--dry-run] [<git-ref>]       deploy a release.yml artifact
#   DEPLOY_HOST=your-server scripts/deploy.sh [--dry-run] --rollback [<backup>]
#                                    switch back to sealpilot.prev, optionally restoring a DB backup
#
# The server downloads the binary itself (the public release asset, or a signed, short-lived
# artifact URL), so nothing large is copied from this machine and no token is ever stored
# on, or sent to, the server. The build matches the server's `uname -m` (x86_64 or aarch64).
#
# Environment:
#   DEPLOY_HOST          ssh host: anything ssh accepts (user@host or a ~/.ssh/config alias). Required.
#   DEPLOY_SSH           ssh command (default: ssh); tests point it at a local stub
#   DEPLOY_REPO          GitHub repo owner/name (default: beyond009/sealpilot; or your fork)
#   DEPLOY_SERVICE       systemd unit on the server (default: sealpilot)
#   DEPLOY_BIN_DIR       binary directory on the server (default: /opt/sealpilot)
#   DEPLOY_DATA_DIR      data directory on the server (default: /var/lib/sealpilot/data)
#   DEPLOY_HEALTH_URL    URL checked from the server (default: http://127.0.0.1:8080/api/session)
#   DEPLOY_KEEP          pre-deploy DB backups to keep (default: 5)
#   DEPLOY_REMOTE_ROOT   path prefix for every server path; tests only (default: empty)
#   DEPLOY_POLL          seconds between workflow polls (default: 15)
#   DEPLOY_HEALTH_SECS   health-check window in seconds (default: 60)
#   DEPLOY_RUN_TIMEOUT   seconds to wait for a release.yml run (default: 2700)
set -euo pipefail

REPO=${DEPLOY_REPO:-beyond009/sealpilot}
HOST=${DEPLOY_HOST:-}
SSH=${DEPLOY_SSH:-ssh}
SERVICE=${DEPLOY_SERVICE:-sealpilot}
BIN_DIR=${DEPLOY_BIN_DIR:-/opt/sealpilot}
DATA_DIR=${DEPLOY_DATA_DIR:-/var/lib/sealpilot/data}
HEALTH_URL=${DEPLOY_HEALTH_URL:-http://127.0.0.1:8080/api/session}
KEEP=${DEPLOY_KEEP:-5}
WORKFLOW=release.yml
ARTIFACT= # sealpilot-linux-<arch>, set once the server's architecture is known
POLL=${DEPLOY_POLL:-15}
HEALTH_SECS=${DEPLOY_HEALTH_SECS:-60}
RUN_TIMEOUT=${DEPLOY_RUN_TIMEOUT:-2700}

DRY_RUN=0
MODE=deploy
REF=main
BACKUP_NAME=

usage() { sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while (($#)); do
  case $1 in
    --dry-run) DRY_RUN=1 ;;
    --rollback)
      MODE=rollback
      if [[ $# -gt 1 && $2 != -* ]]; then BACKUP_NAME=$2; shift; fi
      ;;
    --release)
      MODE=release
      [[ $# -gt 1 && $2 != -* ]] || { echo "--release needs a tag (e.g. v0.1.0)" >&2; usage 2; }
      REF=$2
      shift
      ;;
    -h | --help) usage 0 ;;
    -*) echo "unknown option: $1" >&2; usage 2 ;;
    *) REF=$1 ;;
  esac
  shift
done

log() { printf '\033[1;34m==>\033[0m %s\n' "$*" >&2; }
warn() { printf '\033[1;33mwarn:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

[[ -n $HOST ]] || die "set DEPLOY_HOST to your server's ssh host (user@host or an ~/.ssh/config alias); there is no default"
[[ $REPO =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || die "DEPLOY_REPO must be owner/name, not $REPO"
[[ $KEEP =~ ^[1-9][0-9]*$ ]] || die "DEPLOY_KEEP must be a positive number"

# retry <attempts> <cmd...>: the GitHub API sometimes times out; back off and try again.
retry() {
  local n=$1 i=1 delay=2 out
  shift
  while :; do
    if out=$("$@" 2>/dev/null); then printf '%s' "$out"; return 0; fi
    ((i >= n)) && { warn "failed after $n attempts: $1 $2"; return 1; }
    sleep "$delay"
    ((delay < 30)) && delay=$((delay * 2))
    i=$((i + 1))
  done
}

# Run the remote program on the server: shell variables first, then the body, all on
# stdin so nothing sensitive (the signed URL) shows up in argv on either side.
remote() { # remote <vars-text>
  { printf '%s\n' "$1"; remote_body; } | $SSH "$HOST" bash -s
}

# Quote a value for the remote shell.
q() { printf '%q' "$1"; }

# ---------------------------------------------------------------------------------------
# Everything below remote_body runs ON THE SERVER (bash), never locally.
remote_body() {
  cat <<'REMOTE'
set -euo pipefail
R=${REMOTE_ROOT:-}
SVC=${SERVICE:-sealpilot}
BIN_DIR=$R${BIN_DIR:-/opt/sealpilot}
BIN=$BIN_DIR/sealpilot
PREV=$BIN_DIR/sealpilot.prev
MARK=$BIN_DIR/DEPLOYED
DATA=$R${DATA_DIR:-/var/lib/sealpilot/data}
DB=$DATA/sealpilot.db
HEALTH_URL=${HEALTH_URL:-http://127.0.0.1:8080/api/session}
HEALTH_SECS=${HEALTH_SECS:-60}
KEEP=${KEEP:-5}
ARCH=${ARCH:-x86_64}

say() { printf '    [server] %s\n' "$*" >&2; }
fail() { printf '    [server] FAILED: %s\n' "$*" >&2; exit 1; }
out() { printf 'RESULT %s=%s\n' "$1" "$2"; }   # machine-readable lines for the summary

mark_sha() { [[ -f $1 ]] && awk '{print $1; exit}' "$1" || echo unknown; }

# sqlite helpers via python3 (the server has no sqlite3 CLI)
db_backup() { # src dst: online backup API, safe while the app is running
  python3 -I - "$1" "$2" <<'PY'
import sqlite3, sys
src = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True, timeout=30)
dst = sqlite3.connect(sys.argv[2])
with dst:
    src.backup(dst)
ok = dst.execute("PRAGMA quick_check").fetchone()[0]
dst.close(); src.close()
sys.exit(0 if ok == "ok" else f"backup quick_check: {ok}")
PY
}
db_restore() { # backup db: overwrite db from backup (service must be stopped)
  python3 -I - "$1" "$2" <<'PY'
import sqlite3, sys
src = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
dst = sqlite3.connect(sys.argv[2])
with dst:
    src.backup(dst)
dst.execute("PRAGMA wal_checkpoint(TRUNCATE)")
dst.close(); src.close()
PY
}
db_schema() { # print a fingerprint of the schema (user_version + all DDL)
  [[ -f $1 ]] || { echo none; return; }
  python3 -I - "$1" <<'PY'
import hashlib, sqlite3, sys
c = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True, timeout=30)
v = c.execute("PRAGMA user_version").fetchone()[0]
ddl = "\n".join(r[0] or "" for r in c.execute("SELECT sql FROM sqlite_master ORDER BY type, name"))
print(f"{v}-{hashlib.sha256(ddl.encode()).hexdigest()[:16]}")
PY
}

journal_since() { journalctl -u "$SVC" --since "@$1" --no-pager -o cat 2>/dev/null || true; }

# health_check <since-epoch>: unit active, /api/session 200 twice in a row, no ERROR lines.
health_check() {
  local since=$1 deadline=$((SECONDS + HEALTH_SECS)) good=0 code
  while ((SECONDS < deadline)); do
    if journal_since "$since" | grep -q 'ERROR'; then say "ERROR lines in journal"; return 1; fi
    if systemctl is-active --quiet "$SVC"; then
      code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 "$HEALTH_URL" || true)
      if [[ $code == 200 ]]; then
        good=$((good + 1))
        ((good >= 2)) && break
      else
        good=0
      fi
    else
      good=0
    fi
    sleep 2
  done
  ((good >= 2)) || { say "not healthy within ${HEALTH_SECS}s (active=$(systemctl is-active "$SVC" || true), last http=${code:-none})"; return 1; }
  ! journal_since "$since" | grep -q 'ERROR' || { say "ERROR lines in journal"; return 1; }
}

restart_at() { # restart the unit, echo the epoch just before
  local t
  t=$(date +%s)
  systemctl restart "$SVC" >&2
  echo "$t"
}

lock() {
  exec 9>"$BIN_DIR/.deploy.lock"
  flock -n 9 || fail "another deploy is running"
}

probe() {
  say "current: $(mark_sha "$MARK")  prev: $(mark_sha "$MARK.prev")  binary: $([[ -f $BIN ]] && echo yes || echo no)  prev binary: $([[ -f $PREV ]] && echo yes || echo no)"
  say "unit: $(systemctl is-active "$SVC" || true)  db: $([[ -f $DB ]] && echo present || echo missing)  schema: $(db_schema "$DB")"
  say "free on $BIN_DIR: $(df -h "$BIN_DIR" | awk 'NR==2{print $4}')  backups: $(find "$DATA" -maxdepth 1 -name 'backup-pre-*.db' 2>/dev/null | wc -l)"
  out old "$(mark_sha "$MARK")"
}

do_deploy() {
  [[ -n ${URL:-} && -n ${SHA:-} ]] || fail "missing URL/SHA"
  lock
  local sha7=${SHA:0:7} old backup='' schema_before since
  old=$(mark_sha "$MARK")
  out old "$old"

  # 1. download + verify
  WORK=$(mktemp -d "$BIN_DIR/.incoming.XXXXXX")
  trap 'rm -rf "$WORK"' EXIT
  local work=$WORK
  local zpath=-
  if [[ ${KIND:-artifact} == release ]]; then
    [[ -n ${SUM_URL:-} ]] || fail "missing SUM_URL"
    say "downloading release asset"
    curl -fsSL --retry 3 --retry-delay 2 --max-time 600 -o "$work/sealpilot" "$URL" || fail "download failed"
    curl -fsSL --retry 3 --retry-delay 2 --max-time 60 -o "$work/sealpilot.sha256" "$SUM_URL" || fail "checksum download failed"
  else
    say "downloading artifact"
    zpath=$work/a.zip
    curl -fsSL --retry 3 --retry-delay 2 --max-time 600 -o "$zpath" "$URL" || fail "download failed"
  fi
  python3 -I - "$zpath" "$work" "$ARCH" <<'PY' || fail "artifact check failed"
import hashlib, sys, zipfile
zpath, dest, arch = sys.argv[1], sys.argv[2], sys.argv[3]
if zpath != "-":  # a release.yml artifact: a zip with the binary, its sha256 and COMMIT
    with zipfile.ZipFile(zpath) as z:
        names = set(z.namelist())
        for need in ("sealpilot", "sealpilot.sha256"):
            if need not in names:
                sys.exit(f"artifact has no {need} (has: {sorted(names)})")
        z.extract("sealpilot", dest); z.extract("sealpilot.sha256", dest)
        if "COMMIT" in names: z.extract("COMMIT", dest)
want = open(f"{dest}/sealpilot.sha256").read().split()[0].lower()
h = hashlib.sha256()
with open(f"{dest}/sealpilot", "rb") as f:
    for chunk in iter(lambda: f.read(1 << 20), b""): h.update(chunk)
got = h.hexdigest()
if got != want:
    sys.exit(f"sha256 mismatch: artifact says {want}, binary is {got}")
with open(f"{dest}/sealpilot", "rb") as f:
    hdr = f.read(20)
machine = {"x86_64": b"\x3e\x00", "aarch64": b"\xb7\x00"}[arch]  # e_machine, little-endian
if hdr[:4] != b"\x7fELF" or hdr[18:20] != machine:
    sys.exit(f"not an {arch} ELF binary")
print(f"    [server] sha256 ok: {got}", file=sys.stderr)
PY
  if [[ -f $work/COMMIT ]] && [[ $(tr -d '[:space:]' <"$work/COMMIT") != "$SHA" ]]; then
    fail "artifact COMMIT $(cat "$work/COMMIT") != expected $SHA"
  fi
  chmod 755 "$work/sealpilot"

  # 2. back up DB (online backup API), keep newest $KEEP
  schema_before=$(db_schema "$DB")
  if [[ -f $DB ]]; then
    backup=$DATA/backup-pre-$sha7.db
    say "backing up DB -> $backup"
    rm -f "$backup"
    db_backup "$DB" "$backup" || fail "DB backup failed"
    { ls -1t "$DATA"/backup-pre-*.db || true; } | tail -n +$((KEEP + 1)) | while read -r f; do rm -f -- "$f"; say "pruned $f"; done
  else
    say "no DB at $DB yet; skipping backup"
  fi
  out backup "${backup:-none}"

  # 3. swap + restart
  [[ -f $BIN ]] && mv -f "$BIN" "$PREV"
  [[ -f $MARK ]] && mv -f "$MARK" "$MARK.prev"
  mv -f "$work/sealpilot" "$BIN"
  echo "$SHA run=${RUN_ID:-?} $(date -u +%FT%TZ)" >"$MARK"
  say "restarting $SVC"
  since=$(restart_at)

  # 4. health check, else roll back
  if health_check "$since"; then
    say "healthy"
    out new "$SHA"; out health ok
    return 0
  fi
  say "---- journal since restart ----"
  journal_since "$since" | tail -n 80 >&2
  say "-------------------------------"
  if [[ ! -f $PREV ]]; then out health "FAILED (no sealpilot.prev to roll back to)"; exit 3; fi
  say "rolling back to sealpilot.prev"
  systemctl stop "$SVC" >&2 || true
  mv -f "$BIN" "$BIN_DIR/sealpilot.failed"
  mv -f "$PREV" "$BIN"
  [[ -f $MARK.prev ]] && mv -f "$MARK.prev" "$MARK"
  if [[ -n $backup && $(db_schema "$DB") != "$schema_before" ]]; then
    say "schema changed ($schema_before -> $(db_schema "$DB")); restoring $backup"
    db_restore "$backup" "$DB"
    out db_restored "$backup"
  fi
  sleep 1 # so the journal window starts after the stopped process's last line
  since=$(date +%s)
  systemctl start "$SVC" >&2
  if health_check "$since"; then out health "FAILED, rolled back to $old (healthy)"
  else out health "FAILED, rolled back to $old, which is ALSO UNHEALTHY"; fi
  out new "$old"
  exit 3
}

do_rollback() {
  lock
  [[ -f $PREV ]] || fail "no $PREV to roll back to"
  local old since tmp
  old=$(mark_sha "$MARK")
  out old "$old"
  if [[ -n ${BACKUP_NAME:-} ]]; then
    [[ $BACKUP_NAME =~ ^backup-[A-Za-z0-9._-]+\.db$ ]] || fail "bad backup name: $BACKUP_NAME"
    [[ -f $DATA/$BACKUP_NAME ]] || fail "no such backup: $DATA/$BACKUP_NAME"
  fi
  systemctl stop "$SVC" >&2 || true
  if [[ -n ${BACKUP_NAME:-} ]]; then
    local safety
    safety=$DATA/backup-rollback-$(date -u +%Y%m%dT%H%M%SZ).db
    [[ -f $DB ]] && { db_backup "$DB" "$safety"; say "saved current DB -> $safety"; out backup "$safety"; }
    { ls -1t "$DATA"/backup-rollback-*.db 2>/dev/null || true; } | tail -n +$((KEEP + 1)) | while read -r f; do rm -f -- "$f"; done
    db_restore "$DATA/$BACKUP_NAME" "$DB"
    say "restored $BACKUP_NAME"
    out db_restored "$DATA/$BACKUP_NAME"
  fi
  tmp=$BIN_DIR/.sealpilot.swap
  mv -f "$BIN" "$tmp"; mv -f "$PREV" "$BIN"; mv -f "$tmp" "$PREV"
  if [[ -f $MARK.prev ]]; then
    mv -f "$MARK" "$tmp" 2>/dev/null || : >"$tmp"
    mv -f "$MARK.prev" "$MARK"; mv -f "$tmp" "$MARK.prev"
  else
    [[ -f $MARK ]] && mv -f "$MARK" "$MARK.prev"
  fi
  sleep 1 # so the journal window starts after the stopped process's last line
  since=$(date +%s)
  systemctl start "$SVC" >&2
  out new "$(mark_sha "$MARK")"
  if health_check "$since"; then out health ok; else
    journal_since "$since" | tail -n 80 >&2
    out health FAILED; exit 3
  fi
}

# The script itself arrives on stdin (bash -s): run the actions with stdin detached so no
# child can swallow it. The case is parsed whole before it runs.
case $ACTION in
  arch) out arch "$(uname -m)" ;;
  probe) probe ;;
  deploy) do_deploy ;;
  rollback) do_rollback ;;
  *) fail "unknown action $ACTION" ;;
esac </dev/null
REMOTE
}
# ---------------------------------------------------------------------------------------

common_vars() {
  printf 'REMOTE_ROOT=%s\nHEALTH_SECS=%s\nSERVICE=%s\nBIN_DIR=%s\nDATA_DIR=%s\nHEALTH_URL=%s\nKEEP=%s\n' \
    "$(q "${DEPLOY_REMOTE_ROOT:-}")" "$(q "$HEALTH_SECS")" "$(q "$SERVICE")" "$(q "$BIN_DIR")" \
    "$(q "$DATA_DIR")" "$(q "$HEALTH_URL")" "$(q "$KEEP")"
}

# server_arch: the release asset suffix for the server's `uname -m`, or a message and status 1.
server_arch() {
  local m
  m=$(remote "$(common_vars)"$'\nACTION=arch' | awk -F= '/^RESULT arch=/{print $2; exit}') || true
  case $m in
    x86_64 | amd64) echo x86_64 ;;
    aarch64 | arm64) echo aarch64 ;;
    '') echo "cannot read the server's architecture (uname -m over ssh)" >&2; return 1 ;;
    *) echo "the server is $m; releases are built for x86_64 and aarch64 only" >&2; return 1 ;;
  esac
}

summary() { # reads RESULT lines from the remote output file (bash 3.2 safe: macOS)
  local f=$1
  get() { grep "^RESULT $1=" "$f" | tail -n 1 | cut -d= -f2-; }
  echo
  echo "---------------- summary ----------------"
  printf '  old commit : %s\n' "$(get old || true)"
  printf '  new commit : %s\n' "$(get new || true)"
  printf '  backup     : %s\n' "$(get backup || true)"
  if grep -q '^RESULT db_restored=' "$f"; then printf '  db restored: %s\n' "$(get db_restored)"; fi
  printf '  health     : %s\n' "$(get health || true)"
  echo "-----------------------------------------"
}

run_remote() { # run_remote <vars>: tee output, print summary, propagate status
  local f rc=0
  f=$(mktemp)
  remote "$1" | tee "$f" | grep -v '^RESULT ' || rc=${PIPESTATUS[0]}
  summary "$f"
  rm -f "$f"
  return "$rc"
}

# ---------------------------------------------------------------------------------------
if [[ $MODE == rollback ]]; then
  if ((DRY_RUN)); then
    log "dry run: would, on $HOST: stop $SERVICE, swap sealpilot <-> sealpilot.prev${BACKUP_NAME:+, restore $BACKUP_NAME (after saving the current DB)}, start, health-check ${HEALTH_SECS}s"
    remote "$(common_vars)"$'\nACTION=probe' | grep -v '^RESULT ' || true
    exit 0
  fi
  log "rolling back on $HOST${BACKUP_NAME:+ (restoring $BACKUP_NAME)}"
  run_remote "$(common_vars)"$'\n'"ACTION=rollback"$'\n'"BACKUP_NAME=$(q "$BACKUP_NAME")"
  exit
fi

if [[ $MODE == release ]]; then
  # A published GitHub Release: public URLs, no token or gh needed.
  [[ $REF =~ ^[A-Za-z0-9._-]+$ ]] || die "bad tag: $REF"
fi
ARCH=$(server_arch) || die "unsupported server"
ARTIFACT=sealpilot-linux-$ARCH
log "server architecture: $ARCH (asset $ARTIFACT)"

if [[ $MODE == release ]]; then
  log "resolving tag $REF"
  refs=$(retry 5 git ls-remote "https://github.com/$REPO" "refs/tags/$REF" "refs/tags/$REF^{}") || die "cannot list tags of $REPO"
  SHA=$(printf '%s\n' "$refs" | awk -v t="refs/tags/$REF^{}" '$2==t{print $1}')
  [[ -n $SHA ]] || SHA=$(printf '%s\n' "$refs" | awk -v t="refs/tags/$REF" '$2==t{print $1}')
  [[ $SHA =~ ^[0-9a-f]{40}$ ]] || die "no tag $REF in $REPO"
  base="https://github.com/$REPO/releases/download/$REF"
  if ((DRY_RUN)); then
    log "dry run: would deploy release $REF (commit $SHA) to $HOST:"
    cat >&2 <<EOF
    1. server: curl $base/$ARTIFACT and its .sha256, verify the sha256 and that it is an $ARCH ELF
    2. server: online-backup the DB to $DATA_DIR/backup-pre-${SHA:0:7}.db, keep newest $KEEP
    3. server: sealpilot -> sealpilot.prev, new -> sealpilot, systemctl restart $SERVICE
    4. server: health check ${HEALTH_SECS}s ($SERVICE active, $HEALTH_URL 200, no ERROR in journal);
       on failure roll back the binary (and the DB if the schema changed) and print the logs
EOF
    log "current server state:"
    remote "$(common_vars)"$'\nACTION=probe' | grep -v '^RESULT ' || true
    exit 0
  fi
  log "deploying release $REF (${SHA:0:7}) to $HOST"
  run_remote "$(common_vars)
ACTION=deploy
KIND=release
ARCH=$(q "$ARCH")
SHA=$(q "$SHA")
RUN_ID=$(q "$REF")
URL=$(q "$base/$ARTIFACT")
SUM_URL=$(q "$base/$ARTIFACT.sha256")"
  exit
fi

command -v gh >/dev/null || die "gh not installed"
retry 3 gh auth status >/dev/null || die "gh is not logged in"

# 1. resolve ref -> sha, find or start a release run
log "resolving $REF"
SHA=$(retry 5 gh api "repos/$REPO/commits/$REF" --jq .sha) || die "cannot resolve $REF"
[[ $SHA =~ ^[0-9a-f]{40}$ ]] || die "bad sha for $REF: $SHA"
log "commit $SHA"

runs_for() { # runs_for <sha> <status-filter-jq>
  retry 5 gh run list -R "$REPO" --workflow "$WORKFLOW" --commit "$1" --limit 20 \
    --json databaseId,status,conclusion --jq "$2"
}

has_artifact() {
  local n
  n=$(retry 5 gh api "repos/$REPO/actions/runs/$1/artifacts" \
    --jq "[.artifacts[] | select(.name==\"$ARTIFACT\" and .expired==false)] | length") || return 1
  [[ $n -ge 1 ]]
}

RUN_ID=
ok_runs=$(runs_for "$SHA" '.[] | select(.conclusion=="success") | .databaseId') || die "cannot list workflow runs"
for id in $ok_runs; do
  if has_artifact "$id"; then RUN_ID=$id; break; fi
done
if [[ -n $RUN_ID ]]; then
  log "reusing successful run $RUN_ID"
else
  RUN_ID=$(runs_for "$SHA" '[.[] | select(.status!="completed")][0].databaseId // empty') || die "cannot list workflow runs"
  if [[ -n $RUN_ID ]]; then
    log "waiting for run $RUN_ID already in progress for this commit"
  elif ((DRY_RUN)); then
    log "dry run: would trigger $WORKFLOW on $REF and wait for it"
  else
    [[ $REF =~ ^[0-9a-f]{7,40}$ ]] && die "$REF looks like a sha; workflow_dispatch needs a branch or tag (no successful run exists for it)"
    before=$(runs_for "$SHA" '.[].databaseId') || die "cannot list workflow runs"
    before=${before//$'\n'/ }
    log "triggering $WORKFLOW on $REF"
    retry 3 gh workflow run "$WORKFLOW" -R "$REPO" --ref "$REF" >/dev/null || die "cannot trigger workflow"
    for _ in $(seq 1 40); do
      sleep 3
      for id in $(runs_for "$SHA" '.[].databaseId' || true); do
        [[ " $before " == *" $id "* ]] || { RUN_ID=$id; break 2; }
      done
    done
    [[ -n $RUN_ID ]] || die "triggered, but no new run for $SHA appeared ($REF may have moved; rerun)"
    log "started run $RUN_ID"
  fi
fi

# wait for the run
if [[ -n $RUN_ID ]]; then
  start=$SECONDS fails=0 last=
  while :; do
    if st=$(retry 3 gh run view "$RUN_ID" -R "$REPO" --json status,conclusion --jq '.status+" "+.conclusion'); then
      fails=0
      [[ $st != "$last" ]] && log "run $RUN_ID: $st" && last=$st
      case $st in
        "completed success") break ;;
        completed*) die "run $RUN_ID finished: $st (https://github.com/$REPO/actions/runs/$RUN_ID)" ;;
      esac
    else
      fails=$((fails + 1))
      ((fails > 10)) && die "GitHub API kept failing while polling run $RUN_ID"
    fi
    ((SECONDS - start > RUN_TIMEOUT)) && die "run $RUN_ID still not done after ${RUN_TIMEOUT}s"
    ((DRY_RUN)) && { log "dry run: not waiting for run $RUN_ID"; break; }
    sleep "$POLL"
  done
fi

ART_ID=
if [[ -n $RUN_ID ]]; then
  ART_ID=$(retry 5 gh api "repos/$REPO/actions/runs/$RUN_ID/artifacts" \
    --jq "[.artifacts[] | select(.name==\"$ARTIFACT\" and .expired==false)][0].id // empty") || true
fi

if ((DRY_RUN)); then
  log "dry run: would deploy $SHA (run ${RUN_ID:-<new>}, artifact ${ART_ID:-<pending>}) to $HOST:"
  cat >&2 <<EOF
    1. ask GitHub for a short-lived signed download URL for the artifact (token stays here)
    2. server: curl the zip, unzip with python3, verify sha256 against sealpilot.sha256 and that it is an $ARCH ELF
    3. server: online-backup the DB to $DATA_DIR/backup-pre-${SHA:0:7}.db, keep newest $KEEP
    4. server: sealpilot -> sealpilot.prev, new -> sealpilot, systemctl restart $SERVICE
    5. server: health check ${HEALTH_SECS}s ($SERVICE active, $HEALTH_URL 200, no ERROR in journal);
       on failure roll back the binary (and the DB if the schema changed) and print the logs
EOF
  log "current server state:"
  remote "$(common_vars)"$'\nACTION=probe' | grep -v '^RESULT ' || true
  exit 0
fi

[[ -n $ART_ID ]] || die "run $RUN_ID has no unexpired $ARTIFACT artifact"

# 2. signed URL: the token goes to curl on stdin (not argv), the URL never gets printed
signed_url() {
  printf 'header = "Authorization: Bearer %s"\n' "$(gh auth token)" |
    curl -s -o /dev/null -w '%{redirect_url}' --max-time 30 -K - \
      -H 'Accept: application/vnd.github+json' \
      "https://api.github.com/repos/$REPO/actions/artifacts/$ART_ID/zip"
}
URL=$(retry 5 signed_url) || die "cannot get artifact download URL"
[[ $URL == https://* ]] || die "unexpected artifact redirect (no URL returned)"

log "deploying ${SHA:0:7} (run $RUN_ID, artifact $ART_ID) to $HOST"
run_remote "$(common_vars)
ACTION=deploy
ARCH=$(q "$ARCH")
SHA=$(q "$SHA")
RUN_ID=$(q "$RUN_ID")
URL=$(q "$URL")"

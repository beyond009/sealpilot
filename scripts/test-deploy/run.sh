#!/usr/bin/env bash
# Fake-server tests for scripts/deploy.sh: no ssh, no server, no network.
#
#   scripts/test-deploy/run.sh [path/to/deploy.sh]
#
# bin/fake-ssh runs the remote program locally with the stubs in rbin/ (systemctl, journalctl, curl,
# uname) first on PATH; every server path lives under a temp DEPLOY_REMOTE_ROOT. bin/ also stubs gh, git and
# the local curl. See docs/deploy.md, "Testing without a server".
set -u
HARNESS=$(cd "$(dirname "$0")" && pwd)
export HARNESS
DEPLOY=${1:-$HARNESS/../deploy.sh}
ORIG_PATH=$PATH
SHA=0123456789abcdef0123456789abcdef01234567
pass=0 failn=0 T='' FAKE='' ROOT=''
TMPS=()
trap 'rm -rf "${TMPS[@]}"' EXIT

check() { # check <name> <command...>
  local name=$1
  shift
  if "$@"; then
    echo "  PASS: $name"
    pass=$((pass + 1))
  else
    echo "  FAIL: $name"
    failn=$((failn + 1))
    sed 's/^/        | /' "$T/out" 2>/dev/null | tail -n 15
  fi
}

# mkbin <path> <arch> <text>: a fake ELF header for <arch> followed by <text>.
mkbin() {
  python3 -I -c '
import sys
hdr = bytearray(64); hdr[:4] = b"\x7fELF"
hdr[18:20] = {"x86_64": b"\x3e\x00", "aarch64": b"\xb7\x00"}[sys.argv[2]]
open(sys.argv[1], "wb").write(bytes(hdr) + sys.argv[3].encode())' "$@"
}

# mkzip <binary> <zip> <good|badsha>: a release.yml artifact.
mkzip() {
  python3 -I -c '
import hashlib, sys, zipfile
data = open(sys.argv[1], "rb").read()
h = "0" * 64 if sys.argv[3] == "badsha" else hashlib.sha256(data).hexdigest()
with zipfile.ZipFile(sys.argv[2], "w") as z:
    z.writestr("sealpilot", data)
    z.writestr("sealpilot.sha256", f"{h}  sealpilot\n")
    z.writestr("COMMIT", sys.argv[4] + "\n")' "$@" "$SHA"
}

# mkrelease <binary> <asset-name>: a published release asset and its .sha256 (named like release.yml does).
mkrelease() {
  mkdir -p "$FAKE/release"
  cp "$1" "$FAKE/release/$2"
  (cd "$FAKE/release" && sha256sum "$2" >"$2.sha256")
}

db() { python3 -I -c "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); $1; c.commit()" "$2"; }
rows() { python3 -I -c "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('select count(*) from t').fetchone()[0])" "$ROOT/var/lib/sealpilot/data/$1"; }
tables() { python3 -I -c "import sqlite3,sys; print(','.join(r[0] for r in sqlite3.connect(sys.argv[1]).execute('select name from sqlite_master order by name')))" "$ROOT/var/lib/sealpilot/data/$1"; }
has() { grep -q "$2" "$ROOT/opt/sealpilot/$1"; }
out_has() { grep -q -- "$1" "$T/out"; }
snapshot() { (cd "$ROOT" && find . -type f -exec sha256sum {} + | sort); }

setup() { # setup <arch> <new-binary-text> [good|badsha]
  T=$(mktemp -d)
  TMPS+=("$T")
  FAKE=$T/fake ROOT=$T/root
  export FAKE DEPLOY_REMOTE_ROOT=$ROOT
  mkdir -p "$FAKE" "$ROOT/opt/sealpilot" "$ROOT/var/lib/sealpilot/data"
  echo "$1" >"$FAKE/arch"
  mkbin "$ROOT/opt/sealpilot/sealpilot" "$1" VERold
  mkbin "$ROOT/opt/sealpilot/sealpilot.prev" "$1" VERolder
  echo "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa run=1 x" >"$ROOT/opt/sealpilot/DEPLOYED"
  echo "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb run=0 x" >"$ROOT/opt/sealpilot/DEPLOYED.prev"
  db "c.execute('create table t(x)'); c.execute('insert into t values (1)')" "$ROOT/var/lib/sealpilot/data/sealpilot.db"
  local i
  for i in 1 2 3 4 5 6; do
    echo x >"$ROOT/var/lib/sealpilot/data/backup-pre-old$i.db"
    touch -d "-$i hours" "$ROOT/var/lib/sealpilot/data/backup-pre-old$i.db"
  done
  echo active >"$FAKE/unit"
  mkbin "$T/newbin" "$1" "$2"
  mkzip "$T/newbin" "$FAKE/artifact.zip" "${3:-good}"
  export PATH=$HARNESS/bin:$ORIG_PATH DEPLOY_SSH=$HARNESS/bin/fake-ssh DEPLOY_HOST=fake DEPLOY_REPO=o/r \
    DEPLOY_POLL=0 DEPLOY_HEALTH_SECS=6
}

deploy() { "$DEPLOY" "$@" >"$T/out" 2>&1; }

echo "== artifact: happy path (existing successful run reused)"
setup x86_64 VERnew
touch "$FAKE/run_success"
deploy main
check "exit 0" test $? = 0
check "new binary installed" has sealpilot VERnew
check "old binary is .prev" has sealpilot.prev VERold
check "marker updated" has DEPLOYED "^$SHA"
check "backup made" test "$(rows backup-pre-0123456.db)" = 1
check "only 5 backups kept" test "$(find "$ROOT/var/lib/sealpilot/data" -name 'backup-pre-*.db' | wc -l)" = 5
check "oldest backup pruned" test -f "$ROOT/var/lib/sealpilot/data/backup-pre-old1.db" -a ! -f "$ROOT/var/lib/sealpilot/data/backup-pre-old6.db"
check "no workflow triggered" test ! -f "$FAKE/triggered"
check "x86_64 artifact chosen" grep -q 'sealpilot-linux-x86_64' "$FAKE/gh.log"
check "summary" out_has 'old commit : aaaa'
check "summary health" out_has 'health     : ok'
check "no secrets printed" bash -c "! grep -q 'FAKESECRET\|SIGNEDSECRET' '$T/out'"
check "no incoming dir left" bash -c "! ls -d '$ROOT'/opt/sealpilot/.incoming.* 2>/dev/null"

echo "== artifact: trigger + flaky API, aarch64 server"
setup aarch64 VERnew2
echo 2 >"$FAKE/gh_flaky"
deploy main
check "exit 0" test $? = 0
check "workflow triggered" test -f "$FAKE/triggered"
check "polled run 222" grep -q 'run view 222' "$FAKE/gh.log"
check "aarch64 artifact chosen" grep -q 'sealpilot-linux-aarch64' "$FAKE/gh.log"
check "no x86_64 artifact asked for" bash -c "! grep -q 'sealpilot-linux-x86_64' '$FAKE/gh.log'"
check "new binary installed" has sealpilot VERnew2

echo "== artifact: wrong architecture inside the artifact"
setup aarch64 VERnew
touch "$FAKE/run_success"
mkbin "$T/newbin" x86_64 VERx86
mkzip "$T/newbin" "$FAKE/artifact.zip" good
deploy main
check "nonzero exit" test $? != 0
check "arch reported" out_has 'not an aarch64 ELF'
check "binary untouched" has sealpilot VERold

echo "== artifact: sha mismatch"
setup x86_64 VERnew badsha
touch "$FAKE/run_success"
deploy main
check "nonzero exit" test $? != 0
check "mismatch reported" out_has 'sha256 mismatch'
check "binary untouched" has sealpilot VERold
check "no restart" bash -c "! grep -q 'systemctl restart' '$FAKE/calls' 2>/dev/null"
check "no backup made" test ! -f "$ROOT/var/lib/sealpilot/data/backup-pre-0123456.db"

echo "== release: x86_64 server"
setup x86_64 VERrel
mkrelease "$T/newbin" sealpilot-linux-x86_64
mkbin "$T/armbin" aarch64 VERarm
mkrelease "$T/armbin" sealpilot-linux-aarch64
deploy --release v9.9.9
check "exit 0" test $? = 0
check "x86_64 asset downloaded" grep -qx 'https://github.com/o/r/releases/download/v9.9.9/sealpilot-linux-x86_64' "$FAKE/curl.log"
check "its checksum downloaded" grep -qx 'https://github.com/o/r/releases/download/v9.9.9/sealpilot-linux-x86_64.sha256' "$FAKE/curl.log"
check "no aarch64 asset downloaded" bash -c "! grep -q aarch64 '$FAKE/curl.log'"
check "new binary installed" has sealpilot VERrel
check "marker is the peeled tag commit" has DEPLOYED "^$SHA run=v9.9.9"
check "no gh used" test ! -f "$FAKE/gh.log"

echo "== release: aarch64 server"
setup aarch64 VERarm
mkrelease "$T/newbin" sealpilot-linux-aarch64
mkbin "$T/x86bin" x86_64 VERx86
mkrelease "$T/x86bin" sealpilot-linux-x86_64
deploy --release v9.9.9
check "exit 0" test $? = 0
check "architecture logged" out_has 'server architecture: aarch64'
check "aarch64 asset downloaded" grep -qx 'https://github.com/o/r/releases/download/v9.9.9/sealpilot-linux-aarch64' "$FAKE/curl.log"
check "its checksum downloaded" grep -qx 'https://github.com/o/r/releases/download/v9.9.9/sealpilot-linux-aarch64.sha256' "$FAKE/curl.log"
check "no x86_64 asset downloaded" bash -c "! grep -q x86_64 '$FAKE/curl.log'"
check "new binary installed" has sealpilot VERarm

echo "== release: arm64 spelling of uname -m"
setup aarch64 VERarm
echo arm64 >"$FAKE/arch"
mkrelease "$T/newbin" sealpilot-linux-aarch64
deploy --release v9.9.9
check "exit 0" test $? = 0
check "aarch64 asset downloaded" grep -q 'sealpilot-linux-aarch64$' "$FAKE/curl.log"

echo "== release: asset of the wrong architecture"
setup aarch64 VERarm
mkbin "$T/x86bin" x86_64 VERx86
mkrelease "$T/x86bin" sealpilot-linux-aarch64
deploy --release v9.9.9
check "nonzero exit" test $? != 0
check "arch reported" out_has 'not an aarch64 ELF'
check "binary untouched" has sealpilot VERold
check "no restart" bash -c "! grep -q 'systemctl restart' '$FAKE/calls' 2>/dev/null"

echo "== release: asset missing (older release without aarch64)"
setup aarch64 VERarm
mkrelease "$T/newbin" sealpilot-linux-x86_64
deploy --release v9.9.9
check "nonzero exit" test $? != 0
check "download failure reported" out_has 'download failed'
check "binary untouched" has sealpilot VERold

echo "== release: unsupported architecture"
setup x86_64 VERx
echo riscv64 >"$FAKE/arch"
before=$(snapshot)
deploy --release v9.9.9
check "nonzero exit" test $? != 0
check "reason given" out_has 'the server is riscv64'
check "nothing downloaded" test ! -f "$FAKE/curl.log"
check "server files unchanged" test "$before" = "$(snapshot)"

echo "== release: unknown tag"
setup x86_64 VERx
deploy --release v0.0.0
check "nonzero exit" test $? != 0
check "reason given" out_has 'no tag v0.0.0'

echo "== release: --dry-run"
setup aarch64 VERx
before=$(snapshot)
deploy --dry-run --release v9.9.9
check "exit 0" test $? = 0
check "names the asset" out_has 'download/v9.9.9/sealpilot-linux-aarch64 and its .sha256'
check "server files unchanged" test "$before" = "$(snapshot)"
check "nothing downloaded" test ! -f "$FAKE/curl.log"

echo "== failed health check with migration -> rollback"
setup x86_64 "VERbad BAD MIGRATE"
touch "$FAKE/run_success"
deploy main
check "nonzero exit" test $? != 0
check "old binary restored" has sealpilot VERold
check "failed binary kept aside" has sealpilot.failed VERbad
check "marker restored" has DEPLOYED '^aaaa'
check "DB restored (no migration table, 1 row)" test "$(tables sealpilot.db)/$(rows sealpilot.db)" = t/1
check "logs printed" out_has 'ERROR sealpilot: boom'
check "summary says rolled back, healthy" grep -q 'FAILED, rolled back to aaaa.*(healthy)' "$T/out"

echo "== unhealthy http (no ERROR, no migration) -> rollback, DB untouched"
setup x86_64 VERnew
touch "$FAKE/run_success"
echo 503 >"$FAKE/http"
deploy main
check "nonzero exit" test $? != 0
check "old binary restored" has sealpilot VERold
check "DB not restored" bash -c "! grep -q 'db restored' '$T/out'"

echo "== --rollback"
setup x86_64 VERx
deploy --rollback
check "exit 0" test $? = 0
check "binaries swapped" bash -c "grep -q VERolder '$ROOT/opt/sealpilot/sealpilot' && grep -q VERold '$ROOT/opt/sealpilot/sealpilot.prev'"
check "markers swapped" bash -c "grep -q ^bbbb '$ROOT/opt/sealpilot/DEPLOYED' && grep -q ^aaaa '$ROOT/opt/sealpilot/DEPLOYED.prev'"
check "no gh used" test ! -f "$FAKE/gh.log"

echo "== --rollback <backup>"
setup x86_64 VERx
db "c.execute('create table t(x)'); c.executemany('insert into t values (?)',[(1,),(2,),(3,)])" "$ROOT/var/lib/sealpilot/data/backup-pre-abc1234.db"
deploy --rollback backup-pre-abc1234.db
check "exit 0" test $? = 0
check "DB restored from backup (3 rows)" test "$(rows sealpilot.db)" = 3
safety=$(find "$ROOT/var/lib/sealpilot/data" -name 'backup-rollback-*.db' | head -n 1)
check "safety copy of current DB" test -n "$safety" -a "$(rows "$(basename "${safety:-none}")" 2>/dev/null)" = 1
deploy --rollback ../etc/passwd
check "bad backup name rejected" bash -c "! test $? = 0 && grep -q 'bad backup name' '$T/out'"

echo "== artifact: --dry-run changes nothing"
setup x86_64 VERnew
before=$(snapshot)
deploy --dry-run main
check "exit 0" test $? = 0
check "server files unchanged" test "$before" = "$(snapshot)"
check "nothing triggered" bash -c "test ! -f '$FAKE/triggered' && ! grep -q 'systemctl \(re\)\?start\|systemctl stop' '$FAKE/calls' 2>/dev/null"
check "prints steps" bash -c "grep -q 'would trigger' '$T/out' && grep -q 'current:' '$T/out'"
deploy --dry-run --rollback
check "rollback dry-run unchanged" test "$before" = "$(snapshot)"

echo
echo "passed=$pass failed=$failn"
((failn == 0))

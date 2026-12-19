#!/usr/bin/env bash
# Build the static demo and deploy it to Vercel. See docs/deploy.md.
#
#   scripts/deploy-demo.sh [--dry-run] <demo-folder>
#
# <demo-folder> holds the `.vercel` project link (created once by `vercel link`); everything
# else in it is replaced by the fresh build. Runs on the owner's Mac, where the Vercel CLI is
# logged in. Needs the Vercel CLI >= 47.2.2, hence `npx -y vercel@latest`.
set -euo pipefail

DRY_RUN=0
DEST=
for a in "$@"; do
  case $a in
    --dry-run) DRY_RUN=1 ;;
    -h | --help) sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "unknown option: $a" >&2; exit 2 ;;
    *) DEST=$a ;;
  esac
done
[[ -n $DEST ]] || { echo "usage: $0 [--dry-run] <demo-folder>" >&2; exit 2; }

log() { printf '\033[1;34m==>\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WEB=$ROOT/web
OUT=$WEB/dist-demo
[[ -d $DEST ]] || die "no such folder: $DEST"
DEST=$(cd "$DEST" && pwd)
[[ -f $DEST/.vercel/project.json ]] || die "$DEST has no .vercel/project.json (run 'npx -y vercel@latest link' there once)"
case $DEST in "$ROOT" | "$ROOT"/* ) die "the demo folder must be outside the repo" ;; esac

if ((DRY_RUN)); then
  log "dry run: would build $WEB (npm run build:demo), replace everything in $DEST except .vercel, then run 'npx -y vercel@latest deploy --prod --yes' there"
  exit 0
fi

log "building demo"
(cd "$WEB" && { [[ -d node_modules ]] || npm ci --no-audit --no-fund; } && npm run build:demo)
[[ -f $OUT/index.html ]] || die "build produced no $OUT/index.html"

log "syncing into $DEST (keeping .vercel)"
find "$DEST" -mindepth 1 -maxdepth 1 ! -name .vercel -exec rm -rf {} +
cp -R "$OUT"/. "$DEST"/

log "deploying to Vercel (production)"
cd "$DEST"
npx -y vercel@latest deploy --prod --yes

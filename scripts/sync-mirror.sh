#!/bin/sh
# Copies the source tree to a build mirror on the internal disk.
# Needed only when the checkout lives on exFAT: no symlinks (node_modules/.bin),
# large clusters, and slow small-file I/O. One-way; the checkout stays the source of truth.
set -eu
SRC=$(cd "$(dirname "$0")/.." && pwd)
DST=${BACKPROOF_MIRROR:-$HOME/Library/Caches/backproof-build/src}
mkdir -p "$DST"
rsync -a --delete --exclude '._*' --exclude .git --exclude node_modules --exclude target \
  --exclude dist --exclude dist-bridge --exclude test-results --exclude .e2e --exclude playwright-report --exclude release --exclude .DS_Store \
  --exclude 'src-tauri/binaries/restic-*' --exclude 'src-tauri/gen' "$SRC/" "$DST/"
echo "$DST"

#!/usr/bin/env bash
# Fetch the pinned EPANET reference source (OpenWaterAnalytics/EPANET, dev branch).
# The reference is never modified; the instrumented variant is produced by
# applying patches/iter-hook.patch to a separate copy (see Makefile).
set -euo pipefail
COMMIT=57d8bd8ad60e89b57f2a1ac591f05c8e13589866
DEST="$(dirname "$0")/epanet-src"
if [ -d "$DEST/.git" ] && [ "$(git -C "$DEST" rev-parse HEAD)" = "$COMMIT" ]; then
  echo "EPANET already at $COMMIT"; exit 0
fi
rm -rf "$DEST"
git init -q "$DEST"
git -C "$DEST" remote add origin https://github.com/OpenWaterAnalytics/EPANET
git -C "$DEST" fetch -q --depth 1 origin "$COMMIT"
git -C "$DEST" checkout -q FETCH_HEAD
echo "EPANET checked out at $(git -C "$DEST" rev-parse HEAD)"

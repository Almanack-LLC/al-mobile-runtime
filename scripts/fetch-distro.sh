#!/usr/bin/env bash
# Downloads the pinned Alpine image for unkernel.
set -euo pipefail
source "$(dirname "$0")/env.sh"
f="$VENDOR/alpine.erofs"
mkdir -p "$VENDOR"
if [ ! -f "$f" ] || ! verify "$f" "$ALPINE_SHA256" 2>/dev/null; then
  curl -fL --retry 3 -o "$f.part" "$ALPINE_URL"
  verify "$f.part" "$ALPINE_SHA256"
  mv "$f.part" "$f"
fi
echo "$f"

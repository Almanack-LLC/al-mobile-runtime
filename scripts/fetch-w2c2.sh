#!/usr/bin/env bash
# Builds the pinned w2c2 translator into vendor/w2c2 with this repo's patches
# (ext/unkernel-native/patches/w2c2-*.patch) applied (N1, docs/architecture.md
# section 8).
set -euo pipefail
source "$(dirname "$0")/env.sh"
d="$VENDOR/w2c2"
patches=("$ROOT"/ext/unkernel-native/patches/w2c2-*.patch)
stamp="$d/.al-patched"
want="$W2C2_COMMIT $(cat "${patches[@]}" | shasum -a 256 | awk '{print $1}')"
if [ ! -x "$d/w2c2/w2c2" ] || [ "$(cat "$stamp" 2>/dev/null)" != "$want" ]; then
  rm -rf "$d"
  git init -q "$d"
  git -C "$d" fetch -q --depth 1 "$W2C2_REPO" "$W2C2_COMMIT"
  git -C "$d" checkout -q FETCH_HEAD
  for p in "${patches[@]}"; do git -C "$d" apply "$p"; done
  make -s -C "$d/w2c2" -j"$(getconf _NPROCESSORS_ONLN)" >/dev/null
  echo "$want" > "$stamp"
fi
[ "$(git -C "$d" rev-parse HEAD)" = "$W2C2_COMMIT" ] || { echo "vendor/w2c2 is not at $W2C2_COMMIT" >&2; exit 1; }
echo "$d"

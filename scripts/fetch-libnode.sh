#!/usr/bin/env bash
# Downloads the pinned nodejs-mobile Android zip and extracts libnode.so for $ABI.
set -euo pipefail
source "$(dirname "$0")/env.sh"
zip="$VENDOR/nodejs-mobile-android-24.20.0-0.zip"
mkdir -p "$VENDOR"
if [ ! -f "$zip" ] || ! verify "$zip" "$NODEJS_MOBILE_SHA256" 2>/dev/null; then
  curl -fL --retry 3 -o "$zip.part" "$NODEJS_MOBILE_URL"
  verify "$zip.part" "$NODEJS_MOBILE_SHA256"
  mv "$zip.part" "$zip"
fi
out="$VENDOR/nodejs-mobile/$ABI"
mkdir -p "$out"
unzip -o -q -j "$zip" "bin/$ABI/libnode.so" -d "$out"
var="LIBNODE_SHA256_${ABI//-/_}"
verify "$out/libnode.so" "${!var}"
echo "$out/libnode.so"

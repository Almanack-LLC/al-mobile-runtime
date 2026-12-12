#!/usr/bin/env bash
# Builds the APK for $ABI (default armeabi-v7a). Extra arguments go to
# `nsh package`, e.g. --run to install and launch on the connected device.
set -euo pipefail
source "$(dirname "$0")/env.sh"
"$ROOT/scripts/check-env.sh"
"$ROOT/scripts/build-aar.sh"
cd "$ROOT/app"
# The APK is written to local disk (see CARGO_TARGET_DIR in env.sh).
OUT="${OUT:-$HOME/.cache/al-mobile-runtime/out}"
nsh package App.tsx --target android --abi "$ABI" --out "$OUT" "$@"

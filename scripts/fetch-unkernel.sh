#!/usr/bin/env bash
# Extracts the pinned unkernel.wasm from the locked npm tarball into vendor/
# for the native host (N1). Checks the tarball's npm integrity and the
# wasm's SHA-256 (docs/architecture.md section 8).
set -euo pipefail
source "$(dirname "$0")/env.sh"
f="$VENDOR/unkernel.wasm"
mkdir -p "$VENDOR"
if [ ! -f "$f" ] || ! verify "$f" "$UNKERNEL_WASM_SHA256" 2>/dev/null; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL --retry 3 -o "$tmp/unkernel.tgz" "$UNKERNEL_TGZ_URL"
  got="$(openssl dgst -sha512 -binary "$tmp/unkernel.tgz" | openssl base64 -A)"
  [ "$got" = "$UNKERNEL_TGZ_SHA512_B64" ] || { echo "npm integrity mismatch for $UNKERNEL_TGZ_URL" >&2; exit 1; }
  tar -xzf "$tmp/unkernel.tgz" -C "$tmp" package/dist/unkernel.wasm
  verify "$tmp/package/dist/unkernel.wasm" "$UNKERNEL_WASM_SHA256"
  mv "$tmp/package/dist/unkernel.wasm" "$f"
fi
echo "$f"

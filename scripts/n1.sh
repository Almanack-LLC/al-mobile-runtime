#!/usr/bin/env bash
# N1 native host steps (openspec/changes/native-host-w2c2-wasmi), run through
# mise: `mise run n1` does all of them; `mise run n1-<step>` one.
#   fetch          pinned unkernel.wasm and patched w2c2 into vendor/
#   test           host tests (macOS arm64), one test thread
#   audit          executable-memory audit must pass, and its probe must fail
#   build-ios      library build for aarch64-apple-ios
#   build-android  library build for aarch64-linux-android (NDK r27d, API 24)
set -euo pipefail
source "$(dirname "$0")/env.sh"
crate="$ROOT/ext/unkernel-native/Cargo.toml"
case "${1:-}" in
  fetch)
    "$ROOT/scripts/fetch-unkernel.sh"
    "$ROOT/scripts/fetch-w2c2.sh"
    "$ROOT/scripts/fetch-distro.sh" # the block tests read the pinned image (task 4.2)
    ;;
  test)
    cargo test --release --features test-hooks --manifest-path "$crate" -- --test-threads=1
    ;;
  audit)
    "$ROOT/scripts/audit-exec.sh"
    # Positive control: the probe object must be reported and fail the audit.
    set +e
    out="$("$ROOT/scripts/audit-exec.sh" --probe 2>&1)"; rc=$?
    set -e
    printf '%s\n' "$out" | tail -3
    if [ $rc -ne 1 ] || ! printf '%s\n' "$out" | grep -q "^NOT ALLOWED .*probe_exec"; then
      echo "audit probe: expected a NOT ALLOWED probe_exec reference and exit 1, got exit $rc" >&2
      exit 1
    fi
    echo "audit probe: failed as expected"
    ;;
  build-ios)
    cargo build --release --lib --manifest-path "$crate" --target aarch64-apple-ios
    ;;
  build-android)
    bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$NDK_HOST_TAG/bin"
    CC_aarch64_linux_android="$bin/aarch64-linux-android24-clang" \
    AR_aarch64_linux_android="$bin/llvm-ar" \
      cargo build --release --lib --manifest-path "$crate" --target aarch64-linux-android
    ;;
  *)
    echo "usage: $0 fetch|test|audit|build-ios|build-android" >&2
    exit 2
    ;;
esac

#!/usr/bin/env bash
# Verifies the pinned toolchain (docs/architecture.md section 8).
set -euo pipefail
source "$(dirname "$0")/env.sh"
fail=0
check() { if eval "$2" >/dev/null 2>&1; then echo "ok   $1"; else echo "FAIL $1" >&2; fail=1; fi; }
check "nsh 0.9.0"                      '[[ "$(nsh --version)" == "nsh 0.9.0 "* ]]'
check "JDK 17"                         'java -version 2>&1 | grep -q "version \"17"'
check "Android NDK r27d"               '[ -f "$ANDROID_NDK_HOME/source.properties" ] && grep -q "27.3.13750724" "$ANDROID_NDK_HOME/source.properties"'
check "build-tools 35.0.1"             '[ -d "$ANDROID_HOME/build-tools/35.0.1" ]'
check "platforms;android-35"           '[ -d "$ANDROID_HOME/platforms/android-35" ]'
check "rustc 1.99.1"                   '[[ "$(rustc --version)" == "rustc 1.99.1 "* ]]'
check "rust target armv7-linux-androideabi" 'rustup target list --installed | grep -qx armv7-linux-androideabi'
check "npm"                            'command -v npm'
# N1 native host (openspec/changes/native-host-w2c2-wasmi): opt-in with
# --n1, so the Node-based APK job does not need N1's inputs. Fetch them with
# scripts/fetch-unkernel.sh and scripts/fetch-w2c2.sh.
if [ "${1:-}" = "--n1" ]; then
  w2c2_want="$W2C2_COMMIT $(cat "$ROOT"/ext/unkernel-native/patches/w2c2-*.patch | shasum -a 256 | awk '{print $1}')"
  check "rustup component llvm-tools"   'rustup component list --installed | grep -q "^llvm-tools"'
  check "unkernel.wasm $UNKERNEL_WASM_SHA256" 'verify "$VENDOR/unkernel.wasm" "$UNKERNEL_WASM_SHA256"'
  check "w2c2 $W2C2_COMMIT, current patches" '[ "$(git -C "$VENDOR/w2c2" rev-parse HEAD)" = "$W2C2_COMMIT" ] && [ "$(cat "$VENDOR/w2c2/.al-patched")" = "$w2c2_want" ]'
  check "wasmi $WASMI_VERSION (when used)" '! grep -q "^name = \"wasmi\"" "$ROOT/ext/unkernel-native/Cargo.lock" 2>/dev/null || grep -A1 "^name = \"wasmi\"" "$ROOT/ext/unkernel-native/Cargo.lock" | grep -q "version = \"$WASMI_VERSION\""'
fi
exit $fail

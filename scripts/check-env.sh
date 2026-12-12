#!/usr/bin/env bash
# Verifies the pinned toolchain (docs/architecture.md section 8).
set -euo pipefail
source "$(dirname "$0")/env.sh"
fail=0
check() { if eval "$2" >/dev/null 2>&1; then echo "ok   $1"; else echo "FAIL $1" >&2; fail=1; fi; }
check "nsh 0.9.0"                      '[[ "$(nsh --version)" == "nsh 0.9.0 "* ]]'
check "JDK 17"                         '"$JAVA_HOME/bin/java" -version 2>&1 | grep -q "version \"17"'
check "Android NDK r27d"               '[ -f "$ANDROID_NDK_HOME/source.properties" ] && grep -q "27.3.13750724" "$ANDROID_NDK_HOME/source.properties"'
check "build-tools 35.0.1"             '[ -d "$ANDROID_HOME/build-tools/35.0.1" ]'
check "platforms;android-35"           '[ -d "$ANDROID_HOME/platforms/android-35" ]'
check "rustc 1.99.1"                   '[[ "$(rustc --version)" == "rustc 1.99.1 "* ]]'
check "rust target armv7-linux-androideabi" 'rustup target list --installed | grep -qx armv7-linux-androideabi'
check "npm"                            'command -v npm'
exit $fail

# Sourced by the other scripts: pinned toolchain locations (docs/architecture.md section 8).
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ABI="${ABI:-armeabi-v7a}"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/27.3.13750724}"
export JAVA_HOME="${JAVA_HOME:-/opt/homebrew/opt/openjdk@17}"
export PATH="$HOME/.local/bin:$JAVA_HOME/bin:$PATH"
VENDOR="$ROOT/vendor"
BUILD="$ROOT/build"

NODEJS_MOBILE_URL="https://github.com/digidem/nodejs-mobile/releases/download/v24.20.0-0/nodejs-mobile-android-24.20.0-0.zip"
NODEJS_MOBILE_SHA256="f5ffbaf4f2679fa9180b0758c637c2f8fc8828300f95129badf213a028fb37bb"
LIBNODE_SHA256_armeabi_v7a="3567b0fd96dc4dff1e68226bb866b6307e427a0ea8eddca74f49eefec8043265"
LIBNODE_SHA256_arm64_v8a="c323bf14426e3b47f252cd78b167f293cf32748c440a2d573ad84de5c5e35a84"
ALPINE_URL="https://github.com/pithings/unkernel/releases/download/v0.3.0-261208-e33fa0c/alpine.erofs"
ALPINE_SHA256="dc82c43f120ba8e0ff9444dc80da489519c8e97fcd9c979b99630e12f297046a"

case "$ABI" in
  armeabi-v7a) NDK_TRIPLE=arm-linux-androideabi ;;
  arm64-v8a) NDK_TRIPLE=aarch64-linux-android ;;
  *) echo "unsupported ABI $ABI" >&2; exit 1 ;;
esac

sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
verify() { # file expected
  local got; got="$(sha256 "$1")"
  [ "$got" = "$2" ] || { echo "SHA-256 mismatch for $1: $got, expected $2" >&2; return 1; }
}

# Cargo's output lives on local disk: building on the shared volume this
# checkout may sit on failed with truncated .rlib files.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/al-mobile-runtime/target}"

# Bypass cargo wrappers (such as mise command wrappers that cache builds and
# shim the C compiler): cc-rs must see the NDK clang NSH configures, or
# ARM assembly (ring) is built without -march and fails.
PATH="$(printf '%s' "$PATH" | tr ':' '\n' | grep -v '/mise/command-wrappers/' | paste -sd: -)"
export PATH

# Sourced by the other scripts: pinned toolchain locations (docs/architecture.md section 8).
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ABI="${ABI:-armeabi-v7a}"
HOST_OS="$(uname -s)"

case "$HOST_OS" in
  Darwin)
    NDK_HOST_TAG="darwin-x86_64"
    export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
    if [ -z "${JAVA_HOME:-}" ] && [ -d "/opt/homebrew/opt/openjdk@17" ]; then
      export JAVA_HOME="/opt/homebrew/opt/openjdk@17"
    fi
    ;;
  Linux)
    NDK_HOST_TAG="linux-x86_64"
    export ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/usr/local/lib/android/sdk}}"
    ;;
  *)
    echo "unsupported host OS $HOST_OS" >&2
    exit 1
    ;;
esac

export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/27.3.13750724}"
if [ -n "${JAVA_HOME:-}" ]; then
  export PATH="$HOME/.local/bin:$JAVA_HOME/bin:$PATH"
else
  export PATH="$HOME/.local/bin:$PATH"
fi
VENDOR="$ROOT/vendor"
BUILD="$ROOT/build"

NODEJS_MOBILE_URL="https://github.com/digidem/nodejs-mobile/releases/download/v24.20.0-0/nodejs-mobile-android-24.20.0-0.zip"
NODEJS_MOBILE_SHA256="f5ffbaf4f2679fa9180b0758c637c2f8fc8828300f95129badf213a028fb37bb"
LIBNODE_SHA256_armeabi_v7a="3567b0fd96dc4dff1e68226bb866b6307e427a0ea8eddca74f49eefec8043265"
LIBNODE_SHA256_arm64_v8a="c323bf14426e3b47f252cd78b167f293cf32748c440a2d573ad84de5c5e35a84"
ALPINE_URL="https://github.com/pithings/unkernel/releases/download/v0.3.0-261208-e33fa0c/alpine.erofs"
ALPINE_SHA256="dc82c43f120ba8e0ff9444dc80da489519c8e97fcd9c979b99630e12f297046a"
# N1 native host (docs/architecture.md section 8).
UNKERNEL_TGZ_URL="https://registry.npmjs.org/unkernel/-/unkernel-0.3.0-261208-e33fa0c.tgz"
UNKERNEL_TGZ_SHA512_B64="6+to7Y3fOcTYrIeR5dzPgK3lRAcPTcl1NeNhL39yTIuWvCXGcv9DSfIYG0dAMlgvGYcsYO5afTVQcGSrYNs0CQ=="
UNKERNEL_WASM_SHA256="d22b3b9da315ac1ac3f4553eb3df3b9f3387d5ca4d62182189722f44e3f1085e"
W2C2_REPO="https://github.com/turbolent/w2c2.git"
W2C2_COMMIT="b0df88f5f877aed16eae32b1699c55cd0b4d2027"
WASMI_VERSION="2.0.6"

case "$ABI" in
  armeabi-v7a) NDK_TRIPLE=arm-linux-androideabi ;;
  arm64-v8a) NDK_TRIPLE=aarch64-linux-android ;;
  *) echo "unsupported ABI $ABI" >&2; exit 1 ;;
esac

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}
verify() { # file expected
  local got; got="$(sha256 "$1")"
  [ "$got" = "$2" ] || { echo "SHA-256 mismatch for $1: $got, expected $2" >&2; return 1; }
}

# Cargo goes through mbx (mise.toml: rust with mr_boxington). Do not set
# CARGO_TARGET_DIR: mbx manages one target per checkout under its own cache
# on local disk (`mbx cache dir`), which also keeps build output off the
# shared volume this checkout may sit on (it truncated .rlib files).

# Keep mise/mr-boxington cargo caching enabled by default; pass -march=armv7-a
# so cc-rs compiles ring's ARMv7 assembly even when CC is wrapped by a cache shim.
# Set AL_BYPASS_MISE_WRAPPERS=1 to strip /mise/command-wrappers/ if needed.
export CFLAGS_armv7_linux_androideabi="${CFLAGS_armv7_linux_androideabi:--march=armv7-a}"
if [ "${AL_BYPASS_MISE_WRAPPERS:-0}" = "1" ]; then
  PATH="$(printf '%s' "$PATH" | tr ':' '\n' | grep -v '/mise/command-wrappers/' | paste -sd: -)"
  export PATH
fi

#!/usr/bin/env bash
# Assembles app/ext/node-host/android/node-host.aar without Gradle
# (docs/architecture.md section 4.3): libnode.so and libc++_shared.so for $ABI,
# and the Node bundle as one tar asset plus its SHA-256 stamp.
set -euo pipefail
source "$(dirname "$0")/env.sh"
libnode="$("$ROOT/scripts/fetch-libnode.sh")"
distro="$("$ROOT/scripts/fetch-distro.sh")"
libcxx="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/sysroot/usr/lib/$NDK_TRIPLE/libc++_shared.so"
[ -f "$libcxx" ] || { echo "missing $libcxx" >&2; exit 1; }

# The bundle: node-project's sources, its locked dependencies and the image.
bundle="$BUILD/bundle"
rm -rf "$bundle" && mkdir -p "$bundle/distro"
cp "$ROOT/node-project/main.mjs" "$ROOT/node-project/package.json" "$ROOT/node-project/package-lock.json" "$bundle/"
cp -R "$ROOT/node-project/src" "$bundle/src"
(cd "$bundle" && npm ci --omit=dev --no-audit --no-fund --ignore-scripts --silent)
cp "$distro" "$bundle/distro/alpine.erofs"

aar="$BUILD/aar"
rm -rf "$aar" && mkdir -p "$aar/jni/$ABI" "$aar/assets" "$BUILD/empty-classes"
COPYFILE_DISABLE=1 tar -cf "$aar/assets/nodejs-project.tar" -C "$bundle" .
sha256 "$aar/assets/nodejs-project.tar" > "$aar/assets/nodejs-project.sha256"
cp "$libnode" "$libcxx" "$aar/jni/$ABI/"
cat > "$aar/AndroidManifest.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.almanack.nodehost">
    <uses-sdk android:minSdkVersion="24" />
</manifest>
XML
"$JAVA_HOME/bin/jar" cf "$aar/classes.jar" -C "$BUILD/empty-classes" .
out="$ROOT/app/ext/node-host/android/node-host.aar"
mkdir -p "$(dirname "$out")" && rm -f "$out"
(cd "$aar" && zip -q -r -X "$out" AndroidManifest.xml classes.jar jni assets)
echo "$out ($(du -h "$out" | cut -f1), bundle $(cat "$aar/assets/nodejs-project.sha256"))"

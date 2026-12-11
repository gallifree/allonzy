#!/usr/bin/env bash
# Builds the Rust part of the Android app into android/app/src/main/jniLibs.
# Called by Gradle. Needs ANDROID_HOME, or ANDROID_NDK_HOME.
set -euo pipefail

api=33
target=aarch64-linux-android
root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/android/app/src/main/jniLibs/arm64-v8a"
cargo="${CARGO:-cargo}"

if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    ANDROID_NDK_HOME="$(ls -d "${ANDROID_HOME:?}"/ndk/* | sort -V | tail -1)"
fi
prebuilt="$(ls -d "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/* | head -1)"
sysroot="$prebuilt/sysroot"

if [[ "$(uname -sm)" == "Linux aarch64" ]]; then
    # there is no NDK for this host: use its own clang with the NDK's libraries
    llvm="${HOST_LLVM:-$(ls -d /usr/lib/llvm/* | sort -V | tail -1)/bin}"
    resources="$(ls -d "$prebuilt"/lib/clang/* | sort -V | tail -1)"
    export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=--sysroot=$sysroot \
-C link-arg=-fuse-ld=lld -C link-arg=-resource-dir=$resources \
-C link-arg=-L$resources/lib/linux/aarch64 -C link-arg=--target=$target$api"
else
    llvm="$prebuilt/bin"
    export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=--target=$target$api"
fi
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$llvm/clang"
export CC_aarch64_linux_android="$llvm/clang"
export CXX_aarch64_linux_android="$llvm/clang++"
export AR_aarch64_linux_android="$llvm/llvm-ar"
export CFLAGS_aarch64_linux_android="--target=$target$api --sysroot=$sysroot"
export CXXFLAGS_aarch64_linux_android="$CFLAGS_aarch64_linux_android"

cd "$root"
"$cargo" build --release --locked --target "$target" -p allonzy-android -p allonzy-android-helper
built="${CARGO_TARGET_DIR:-$root/target}/$target/release"
mkdir -p "$out"
cp "$built/liballonzy_android.so" "$out/"
# only executables that look like libraries are installed
cp "$built/allonzy-android-helper" "$out/liballonzy_helper.so"

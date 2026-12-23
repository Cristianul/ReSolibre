#!/usr/bin/env bash
# Build the two supported Android ABIs with the SDK's Clang and installed Rust targets.
set -eu
cd "$(dirname "$0")/../.."
ndk="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}"
export PATH="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin:$PATH"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=x86_64-linux-android26-clang
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=aarch64-linux-android26-clang
for abi in x86_64 arm64-v8a; do
    target=x86_64-linux-android
    if [ "$abi" = arm64-v8a ]; then target=aarch64-linux-android; fi
    cargo build --locked --release --target "$target" -p resolibre-mobile
    dest="apps/mobile/android/app/src/main/jniLibs/$abi"
    mkdir -p "$dest"
    llvm-strip -o "$dest/libresolibre_mobile.so" "target/$target/release/libresolibre_mobile.so"
done

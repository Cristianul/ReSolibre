#!/bin/bash
# Build the native controller for the exact Xcode destination and architectures.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$SRCROOT/../../.."
archives=()
for architecture in $ARCHS; do
    case "$PLATFORM_NAME:$architecture" in
        iphoneos:arm64) target=aarch64-apple-ios ;;
        iphonesimulator:arm64) target=aarch64-apple-ios-sim ;;
        iphonesimulator:x86_64) target=x86_64-apple-ios ;;
        *) echo "Unsupported iOS architecture" >&2; exit 1 ;;
    esac
    cargo rustc --locked -p resolibre-mobile --lib --crate-type=staticlib \
        --release --target "$target" --target-dir "$DERIVED_FILE_DIR/cargo"
    archives+=("$DERIVED_FILE_DIR/cargo/$target/release/libresolibre_mobile.a")
done
xcrun lipo -create "${archives[@]}" -output "$DERIVED_FILE_DIR/libresolibre_mobile.a"

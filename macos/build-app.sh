#!/bin/bash
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "Build the Indexer app bundle on macOS with Rust and the Xcode command line tools." >&2
    exit 1
fi

if [[ $# -gt 1 || ( $# -eq 1 && "$1" != "--dmg" ) ]]; then
    echo "Usage: bash macos/build-app.sh [--dmg]" >&2
    exit 2
fi

mac_dir=$(cd "$(dirname "$0")" && pwd)
target=${INDEXER_MACOS_TARGET:-aarch64-apple-darwin}
case "$target" in
    aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) echo "Use aarch64-apple-darwin or x86_64-apple-darwin." >&2; exit 2 ;;
esac
export MACOSX_DEPLOYMENT_TARGET=13.0

dist="$mac_dir/dist"
app="$dist/Indexer.app"

cargo build --manifest-path "$mac_dir/Cargo.toml" --locked --release \
    -p indexer-macos --target "$target" --target-dir "$dist/build"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$dist/build/$target/release/indexer-macos" "$app/Contents/MacOS/indexer-macos"
install -m 644 "$mac_dir/resources/Info.plist" "$app/Contents/Info.plist"
install -m 644 "$mac_dir/../assets/Indexer.icns" "$app/Contents/Resources/Indexer.icns"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app"

if [[ $# -eq 1 ]]; then
    stage=$(mktemp -d "$dist/.dmg.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    ditto "$app" "$stage/Indexer.app"
    ln -s /Applications "$stage/Applications"
    hdiutil create -ov -volname "Indexer" -srcfolder "$stage" -format UDZO "$dist/Indexer.dmg"
fi

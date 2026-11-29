#!/usr/bin/env bash
# Assembles TATA.app (universal: Apple Silicon + Intel) from the release's macOS
# tarballs and zips it. Runs on a macOS runner in publish-packages.yml.
#
#   packaging/macos/build-app.sh VERSION ARM64_TARBALL X86_64_TARBALL OUT_DIR
set -euo pipefail
version=$1 arm=$2 x86=$3 out=$4
work=$(mktemp -d)
tar -xJf "$arm" -C "$work"
tar -xJf "$x86" -C "$work"

app="$out/TATA.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create \
  "$work/tata-app-aarch64-apple-darwin/tata-gui" \
  "$work/tata-app-x86_64-apple-darwin/tata-gui" \
  -output "$app/Contents/MacOS/tata-gui"
sed "s/@VERSION@/$version/g" assets/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
cp assets/macos/TATA.icns "$app/Contents/Resources/TATA.icns"
printf 'APPL????' > "$app/Contents/PkgInfo"

# Ad-hoc signature: no Apple account needed, but Apple Silicon requires one.
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

zip="TATA-$version-macos-universal.zip"
(cd "$out" && ditto -c -k --sequesterRsrc --keepParent TATA.app "$zip")
(cd "$out" && shasum -a 256 "$zip" > "$zip.sha256")
echo "$out/$zip"

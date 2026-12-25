#!/usr/bin/env bash
# Builds Timora.app and a disk image to install it from. Runs on macOS only.
#
#   scripts/package-macos.sh              for Apple Silicon and Intel
#   scripts/package-macos.sh --native     only for this Mac, which is faster
#   scripts/package-macos.sh --notarize   also has Apple check it, for other people
#
# Signs with the "Developer ID Application" certificate in the keychain. Without one
# the app gets no real signature and is good only for trying it.
# See docs/releasing.md for the certificate and what --notarize needs.
set -euo pipefail
cd "$(dirname "$0")/.."

[ "$(uname)" = Darwin ] || { echo "This needs macOS." >&2; exit 1; }

targets="aarch64-apple-darwin x86_64-apple-darwin"
notarize=
for argument in "$@"; do
  case "$argument" in
    --native) targets="$(rustc -vV | sed -n 's/^host: //p')" ;;
    --notarize) notarize=yes ;;
    *) echo "Unknown option: $argument" >&2; exit 2 ;;
  esac
done

identity="${TIMORA_SIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
  identity="$(security find-identity -v -p codesigning \
    | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)"
fi
if [ -z "$identity" ] && [ -n "$notarize" ]; then
  echo "No \"Developer ID Application\" certificate found. See docs/releasing.md." >&2
  exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
source=crates/timora-app/macos
out=target/macos
app="$out/Timora.app"
image="$out/Timora-$version.dmg"
rm -rf "$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/icon.iconset"

# The oldest system GPUI supports. The same as in Info.plist.
export MACOSX_DEPLOYMENT_TARGET=12.0
binaries=()
for target in $targets; do
  rustup target add "$target"
  cargo build --release --locked --package timora-app --target "$target"
  binaries+=("target/$target/release/timora")
done
lipo -create -output "$app/Contents/MacOS/timora" "${binaries[@]}"

for size in 16 32 128 256 512; do
  double=$((size * 2))
  sips -z $size $size "$source/icon.png" --out "$out/icon.iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $double $double "$source/icon.png" --out "$out/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns -o "$app/Contents/Resources/Timora.icns" "$out/icon.iconset"
cp LICENSE "$app/Contents/Resources/"
sed "s/VERSION/$version/" "$source/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

if [ -n "$identity" ]; then
  echo "Signing as $identity"
  codesign --force --options runtime --timestamp --sign "$identity" "$app"
else
  echo "No Developer ID certificate, so the app gets no real signature."
  codesign --force --options runtime --sign - "$app"
fi
codesign --verify --strict --verbose=2 "$app"

# Sends a file to Apple and waits for the answer, usually a few minutes.
check() {
  if [ -n "${TIMORA_NOTARY_KEY_FILE:-}" ]; then
    xcrun notarytool submit "$1" --wait --timeout 30m --key "$TIMORA_NOTARY_KEY_FILE" \
      --key-id "$TIMORA_NOTARY_KEY_ID" --issuer "$TIMORA_NOTARY_ISSUER"
  else
    xcrun notarytool submit "$1" --wait --timeout 30m --keychain-profile timora
  fi
}

# The app gets its own ticket, so that it also opens offline after it was copied.
if [ -n "$notarize" ]; then
  ditto -c -k --keepParent "$app" "$out/Timora.zip"
  check "$out/Timora.zip"
  xcrun stapler staple "$app"
  rm "$out/Timora.zip"
fi

mkdir "$out/image"
cp -R "$app" "$out/image/"
ln -s /Applications "$out/image/Applications"
hdiutil create -quiet -volname Timora -srcfolder "$out/image" -format UDZO "$image"
rm -r "$out/image" "$out/icon.iconset"

if [ -n "$identity" ]; then
  codesign --force --timestamp --sign "$identity" "$image"
fi
if [ -n "$notarize" ]; then
  check "$image"
  xcrun stapler staple "$image"
  spctl --assess --type execute --verbose "$app"
fi
echo "Done: $image"

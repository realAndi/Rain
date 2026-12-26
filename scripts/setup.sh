#!/usr/bin/env bash
# Fetch the official prebuilt libghostty-vt and check it against a pinned hash.
# Safe to run again: it does nothing when the right version is in place.
set -euo pipefail

VERSION=1.1.0
SHA256=b5f38b438b152a9814ecb17b97b8303e61a56533613034f4486af4395def236a
URL="https://release.files.ghostty.org/libghostty-vt/$VERSION/ghostty-vt-$VERSION.xcframework.zip"

root="$(cd "$(dirname "$0")/.." && pwd)"
dest="$root/vendor/ghostty-vt"
arch="$(uname -m)"
stamp="$VERSION-$arch-$SHA256"

if [[ "$(uname -s)" != Darwin ]]; then
  echo "setup.sh only knows the macOS build of libghostty-vt so far." >&2
  exit 1
fi
if [[ -f "$dest/.stamp" && "$(cat "$dest/.stamp")" == "$stamp" ]]; then
  echo "libghostty-vt $VERSION ($arch) is already set up."
  exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
echo "Downloading libghostty-vt $VERSION"
curl -fsSL -o "$tmp/vt.zip" "$URL"
echo "$SHA256  $tmp/vt.zip" | shasum -a 256 -c - >/dev/null || {
  echo "Checksum mismatch for $URL" >&2
  exit 1
}
unzip -q "$tmp/vt.zip" -d "$tmp/x"
slice="$tmp/x/ghostty-vt.xcframework/macos-arm64_x86_64"
rm -rf "$dest"
mkdir -p "$dest/lib" "$dest/include"
lipo -thin "$arch" "$slice/libghostty-vt.a" -output "$dest/lib/libghostty-vt.a"
cp -R "$slice/Headers/ghostty" "$dest/include/"
echo "$stamp" > "$dest/.stamp"
echo "libghostty-vt $VERSION ($arch) is ready in vendor/ghostty-vt"

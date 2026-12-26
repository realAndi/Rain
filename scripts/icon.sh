#!/usr/bin/env bash
# Redraw assets/icon/Rain.icns from scripts/icon.swift.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
swift scripts/icon.swift "$tmp/icon.png"
set="$tmp/Rain.iconset"
mkdir "$set"
for size in 16 32 128 256 512; do
  sips -z $size $size "$tmp/icon.png" --out "$set/icon_${size}x$size.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double "$tmp/icon.png" --out "$set/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$set" -o assets/icon/Rain.icns
sips -z 256 256 "$tmp/icon.png" --out assets/icon/Rain.png >/dev/null
echo "Wrote assets/icon/Rain.icns"

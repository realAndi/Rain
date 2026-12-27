#!/usr/bin/env bash
# Build dist/Rain.app. Pass --install to copy it to /Applications as well, or
# --release to make the zip that goes on GitHub, which other copies of Rain
# update themselves from.
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/setup.sh
cargo build --release -p rain
./scripts/licenses.py
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

# What macOS shows when a program in Rain wants something protected. Without a
# text, macOS stops the program instead of asking.
usage() {
  local key what
  while IFS='|' read -r key what; do
    echo "  <key>NS${key}UsageDescription</key><string>A program running in Rain would like to $what.</string>"
  done <<'KEYS'
AppleEvents|control another app
Bluetooth|use Bluetooth
BluetoothAlways|use Bluetooth
Calendars|access your calendar
Camera|use the camera
Contacts|access your contacts
DesktopFolder|access files on your desktop
DocumentsFolder|access files in your Documents folder
DownloadsFolder|access files in your Downloads folder
LocalNetwork|access the local network
Location|know your location
Microphone|use the microphone
NetworkVolumes|access files on a network volume
PhotoLibrary|access your photos
Reminders|access your reminders
RemovableVolumes|access files on a removable volume
SpeechRecognition|use speech recognition
KEYS
}

app=dist/Rain.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/rain "$app/Contents/MacOS/rain"
cp assets/icon/Rain.icns "$app/Contents/Resources/Rain.icns"
# The licenses of what is inside ask to be passed on with it.
cp LICENSE THIRD_PARTY_LICENSES.txt "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Rain</string>
  <key>CFBundleDisplayName</key><string>Rain</string>
  <key>CFBundleIdentifier</key><string>dev.rain.terminal</string>
  <key>CFBundleExecutable</key><string>rain</string>
  <key>CFBundleIconFile</key><string>Rain</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
$(usage)
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST
# macOS ties permissions, such as access to Documents, to the signature. With a
# certificate they last. An ad-hoc signature is new with every build, so macOS
# asks again. Set RAIN_SIGN_AS to choose a certificate, or to "-" for none.
certificate() {
  local all kind
  all="$(security find-identity -v -p codesigning | grep -v REVOKED || true)"
  for kind in "Developer ID Application" "Apple Development"; do
    if grep -q "\"$kind: " <<<"$all"; then
      # The hash, because a name can belong to an old certificate too.
      grep -m1 "\"$kind: " <<<"$all" | awk '{print $2}'
      return
    fi
  done
  echo -
}
sign_as="${RAIN_SIGN_AS:-$(certificate)}"
# With a timestamp from Apple, a release stays valid after the certificate ends.
timestamp=--timestamp=none
[[ "${1:-}" == --release ]] && timestamp=--timestamp
codesign --force "$timestamp" --sign "$sign_as" "$app"
if [[ "$sign_as" == - ]]; then
  echo "Signed without a certificate: macOS will ask for permissions again after each build."
fi
echo "Built $app ($(du -sh "$app" | cut -f1 | tr -d ' '))"

if [[ "${1:-}" == --install ]]; then
  # Only ever replace this Rain, not another app of the same name.
  if [[ -e /Applications/Rain.app ]]; then
    other="$(defaults read /Applications/Rain.app/Contents/Info CFBundleIdentifier 2>/dev/null || true)"
    if [[ "$other" != dev.rain.terminal ]]; then
      echo "/Applications/Rain.app is a different app (${other:-unknown}). Move it away first." >&2
      exit 1
    fi
  fi
  rm -rf /Applications/Rain.app
  cp -R "$app" /Applications/Rain.app
  echo "Installed /Applications/Rain.app"
fi

if [[ "${1:-}" == --release ]]; then
  # The same check that Rain makes before it uses an update.
  codesign --verify --strict "-R=$(cat assets/signed-by-rain.req)" "$app" || {
    echo "A release has to be signed with the Developer ID in assets/signed-by-rain.req." >&2
    exit 1
  }
  zip="dist/Rain-$version.zip"
  rm -f "$zip"
  ditto -c -k --keepParent "$app" "$zip"
  echo "Made $zip"
fi

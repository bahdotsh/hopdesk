#!/bin/sh
# Builds target/hopdesk.app.
#
# macOS ties what the user allows the app (Accessibility, and reading the
# Desktop, Documents and Downloads folders) to its signature. Without an
# identity the signature changes with every build, and so all of it must be
# allowed again. This takes the first good one that `security find-identity -v
# -p codesigning` lists. To use another, or none:
#
#     HOPDESK_SIGN_ID="Apple Development: ..." scripts/build-mac-app.sh
#     HOPDESK_SIGN_ID=- scripts/build-mac-app.sh
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked -p hopdesk --bin hopdesk
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=target/hopdesk.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp target/release/hopdesk "$app/Contents/MacOS/hopdesk"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>org.hopdesk.hopdesk</string>
    <key>CFBundleName</key><string>hopdesk</string>
    <key>CFBundleExecutable</key><string>hopdesk</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSUIElement</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>hopdesk finds and controls your other devices over your own network.</string>
    <key>NSDesktopFolderUsageDescription</key>
    <string>To send files that you copy or drag from the Desktop to your other devices.</string>
    <key>NSDocumentsFolderUsageDescription</key>
    <string>To send files that you copy or drag from Documents to your other devices.</string>
    <key>NSDownloadsFolderUsageDescription</key>
    <string>To send files that you copy or drag from Downloads to your other devices.</string>
    <key>NSRemovableVolumesUsageDescription</key>
    <string>To send files that you copy or drag from this disk to your other devices.</string>
    <key>NSNetworkVolumesUsageDescription</key>
    <string>To send files that you copy or drag from this server to your other devices.</string>
    <key>NSBonjourServices</key><array><string>_offlineprotocol._tcp</string></array>
</dict>
</plist>
PLIST
found=$(security find-identity -v -p codesigning |
    awk '/CSSMERR/ { next } /"(Developer ID Application|Apple Development)/ { print $2; exit }')
sign=${HOPDESK_SIGN_ID:-${found:--}}
[ "$sign" != - ] || echo "not signed: macOS will ask for its permissions after every build" >&2
codesign --force --options runtime --sign "$sign" "$app"
codesign --verify --strict "$app"
echo "$app"

#!/bin/sh
# Builds target/hopdesk.app.
#
# macOS ties the Accessibility permission to the app's signature. Without an
# identity the signature changes with every build, and so the permission must
# be given again. To keep it, name one from `security find-identity -v -p
# codesigning`:
#
#     HOPDESK_SIGN_ID="Apple Development: ..." scripts/build-mac-app.sh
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
    <key>NSBonjourServices</key><array><string>_offlineprotocol._tcp</string></array>
</dict>
</plist>
PLIST
codesign --force --options runtime --sign "${HOPDESK_SIGN_ID:--}" "$app"
codesign --verify --strict "$app"
echo "$app"

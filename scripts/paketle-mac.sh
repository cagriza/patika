#!/bin/sh
# dist/Patika.app oluşturur: menü çubuğu uygulaması (Dock'ta görünmez), yerel imzalı.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
SURUM=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/Patika.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/patika "$APP/Contents/MacOS/patika"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Patika</string>
  <key>CFBundleDisplayName</key><string>Patika</string>
  <key>CFBundleIdentifier</key><string>app.patika.mac</string>
  <key>CFBundleExecutable</key><string>patika</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$SURUM</string>
  <key>CFBundleVersion</key><string>$SURUM</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$APP"
echo "Hazır: $APP ($SURUM)"

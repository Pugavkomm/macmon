#!/bin/bash
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

# Auto-detect DEVELOPER_DIR if not already set
if [ -z "${DEVELOPER_DIR:-}" ]; then
    if [ -d "/Applications/Xcode.app/Contents/Developer" ]; then
        export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
    elif DETECTED_DEV_DIR="$(xcode-select -p 2>/dev/null)" && [ -n "$DETECTED_DEV_DIR" ] && [ -d "$DETECTED_DEV_DIR" ]; then
        export DEVELOPER_DIR="$DETECTED_DEV_DIR"
    elif [ -d "/Library/Developer/CommandLineTools" ]; then
        export DEVELOPER_DIR="/Library/Developer/CommandLineTools"
    fi
else
    export DEVELOPER_DIR
fi

# Read version from Cargo.toml
APP_VERSION="$(awk -F'"' '/^version[[:space:]]*=/ { print $2; exit }' "$DIR/Cargo.toml")"
APP_VERSION="${APP_VERSION:-2.0.0}"
BUNDLE_VERSION="${APP_VERSION%%.*}"
BUNDLE_VERSION="${BUNDLE_VERSION:-2}"

echo "==> Building MacMon v${APP_VERSION} in release mode..."
cargo build --release

APP_NAME="MacMon.app"
APP_DIR="$DIR/$APP_NAME"
CONTENTS="$APP_DIR/Contents"
MACOS="$CONTENTS/MacOS"
RESOURCES="$CONTENTS/Resources"

echo "==> Packaging into $APP_NAME..."
rm -rf "$APP_DIR"
mkdir -p "$MACOS" "$RESOURCES"

cp target/release/macmon "$MACOS/macmon"
chmod +x "$MACOS/macmon"

if [ -f "$DIR/resources/AppIcon.icns" ]; then
    echo "==> Copying AppIcon.icns to Resources..."
    cp "$DIR/resources/AppIcon.icns" "$RESOURCES/AppIcon.icns"
fi

cat << EOF > "$CONTENTS/Info.plist"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>macmon</string>
    <key>CFBundleIdentifier</key>
    <string>com.macmon.tray</string>
    <key>CFBundleName</key>
    <string>MacMon</string>
    <key>CFBundleDisplayName</key>
    <string>MacMon</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIconName</key>
    <string>AppIcon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${APP_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${BUNDLE_VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "==> Successfully created $APP_NAME (v${APP_VERSION})!"
echo "You can launch it by running:"
echo "    open $APP_NAME"
echo "Or copy it to your Applications folder:"
echo "    cp -R $APP_NAME /Applications/"

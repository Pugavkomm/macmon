#!/bin/bash
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

# Prefer rustup toolchain in ~/.cargo/bin when available (supports cross-targets like x86_64-apple-darwin)
if [ -x "${HOME}/.cargo/bin/cargo" ]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi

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

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
export RUSTFLAGS="${RUSTFLAGS:+${RUSTFLAGS} }-C link-arg=-mmacosx-version-min=${MACOSX_DEPLOYMENT_TARGET}"

# Read version from Cargo.toml
APP_VERSION="$(awk -F'"' '/^version[[:space:]]*=/ { print $2; exit }' "$DIR/Cargo.toml")"
APP_VERSION="${APP_VERSION:-2.0.0}"
BUNDLE_VERSION="${APP_VERSION%%.*}"
BUNDLE_VERSION="${BUNDLE_VERSION:-2}"

TARGET_TRIPLE="${1:-}"
APP_DIR_ARG="${2:-$DIR/MacMon.app}"

stamp_sdk_version() {
    local in_bin="$1"
    local out_bin="$2"
    local tmp_unsigned="${out_bin}.unsigned"
    cp "$in_bin" "$tmp_unsigned"
    codesign --remove-signature "$tmp_unsigned" 2>/dev/null || true
    if [ -n "${MACMON_SDK_VERSION:-}" ]; then
        echo "==> Setting Mach-O build version (minos ${MACOSX_DEPLOYMENT_TARGET}, sdk ${MACMON_SDK_VERSION})..."
        xcrun vtool -set-build-version macos "$MACOSX_DEPLOYMENT_TARGET" "$MACMON_SDK_VERSION" -replace -output "$out_bin" "$tmp_unsigned"
        rm -f "$tmp_unsigned"
    else
        mv "$tmp_unsigned" "$out_bin"
    fi
}

APP_DIR="$APP_DIR_ARG"
APP_NAME="$(basename "$APP_DIR")"
CONTENTS="$APP_DIR/Contents"
MACOS="$CONTENTS/MacOS"
RESOURCES="$CONTENTS/Resources"

WORK_DIR="$(mktemp -d -t macmon_bundle_work.XXXXXX)"
trap 'rm -rf "$WORK_DIR"' EXIT INT TERM

if [ "$TARGET_TRIPLE" = "universal" ]; then
    echo "==> Building MacMon v${APP_VERSION} (universal: arm64 + x86_64, minos ${MACOSX_DEPLOYMENT_TARGET}) in release mode..."
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    stamp_sdk_version "$DIR/target/aarch64-apple-darwin/release/macmon" "$WORK_DIR/macmon-arm64"
    stamp_sdk_version "$DIR/target/x86_64-apple-darwin/release/macmon" "$WORK_DIR/macmon-x86_64"
elif [ -n "$TARGET_TRIPLE" ]; then
    echo "==> Building MacMon v${APP_VERSION} (${TARGET_TRIPLE}, minos ${MACOSX_DEPLOYMENT_TARGET}) in release mode..."
    cargo build --release --target "$TARGET_TRIPLE"
    stamp_sdk_version "$DIR/target/${TARGET_TRIPLE}/release/macmon" "$WORK_DIR/macmon-bin"
else
    echo "==> Building MacMon v${APP_VERSION} (minos ${MACOSX_DEPLOYMENT_TARGET}) in release mode..."
    cargo build --release
    stamp_sdk_version "$DIR/target/release/macmon" "$WORK_DIR/macmon-bin"
fi

echo "==> Packaging into $APP_NAME ($APP_DIR)..."
rm -rf "$APP_DIR"
mkdir -p "$MACOS" "$RESOURCES"

if [ "$TARGET_TRIPLE" = "universal" ]; then
    lipo -create -output "$MACOS/macmon" "$WORK_DIR/macmon-arm64" "$WORK_DIR/macmon-x86_64"
else
    cp "$WORK_DIR/macmon-bin" "$MACOS/macmon"
fi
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
    <string>${MACOSX_DEPLOYMENT_TARGET}</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "==> Cleaning extended attributes and signing $APP_NAME..."
xattr -cr "$APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - --identifier com.macmon.tray "$APP_DIR"
codesign --verify --deep --strict --verbose=2 "$APP_DIR"

echo "==> Successfully created $APP_NAME (v${APP_VERSION})!"
echo "You can launch it by running:"
echo "    open $APP_NAME"
echo "Or copy it to your Applications folder:"
echo "    cp -R $APP_NAME /Applications/"

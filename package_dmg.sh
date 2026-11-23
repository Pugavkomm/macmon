#!/bin/bash
set -euo pipefail

# Directory of this script
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Read version from Cargo.toml
APP_VERSION=""
if [ -f "$DIR/Cargo.toml" ]; then
    APP_VERSION="$(awk -F'"' '/^version[[:space:]]*=/ { print $2; exit }' "$DIR/Cargo.toml")"
fi
APP_VERSION="${APP_VERSION:-2.0.0}"

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    echo "Usage: $0 [APP_BUNDLE_PATH] [OUTPUT_DMG_PATH] [VOLUME_NAME]"
    echo ""
    echo "Creates a compressed macOS DMG installer containing the app bundle"
    echo "and a drag-and-drop symlink to /Applications using native hdiutil."
    echo ""
    echo "Arguments:"
    echo "  APP_BUNDLE_PATH   Path to .app bundle (default: MacMon.app)"
    echo "  OUTPUT_DMG_PATH   Path for generated .dmg (default: MacMon-${APP_VERSION}.dmg)"
    echo "  VOLUME_NAME       Mounted volume name (default: MacMon ${APP_VERSION})"
    exit 0
fi

APP_INPUT="${1:-$DIR/MacMon.app}"
DMG_OUTPUT="${2:-$DIR/MacMon-${APP_VERSION}.dmg}"
VOL_NAME="${3:-MacMon ${APP_VERSION}}"

# Resolve app path
if [[ "$APP_INPUT" != /* ]]; then
    if [ -d "$PWD/$APP_INPUT" ]; then
        APP_PATH="$PWD/$APP_INPUT"
    else
        APP_PATH="$DIR/$APP_INPUT"
    fi
else
    APP_PATH="$APP_INPUT"
fi

# Resolve DMG path
if [[ "$DMG_OUTPUT" != /* ]]; then
    DMG_PATH="$PWD/$DMG_OUTPUT"
else
    DMG_PATH="$DMG_OUTPUT"
fi

# If MacMon.app is missing, attempt to build it via bundle.sh
if [ ! -d "$APP_PATH" ]; then
    if [ -f "$DIR/bundle.sh" ]; then
        echo "==> '$APP_PATH' not found. Building MacMon.app with bundle.sh..."
        (cd "$DIR" && ./bundle.sh)
    fi
fi

if [ ! -d "$APP_PATH" ]; then
    echo "Error: Application bundle '$APP_PATH' not found." >&2
    exit 1
fi

APP_BASENAME="$(basename "$APP_PATH")"

echo "==> Packaging '$APP_BASENAME' into DMG installer..."
echo "    App Source: $APP_PATH"
echo "    DMG Output: $DMG_PATH"
echo "    Volume:     $VOL_NAME"

# Create a clean temporary directory for staging and intermediate files
WORK_DIR="$(mktemp -d -t macmon_dmg_work.XXXXXX)"
STAGING_DIR="$WORK_DIR/staging"
mkdir -p "$STAGING_DIR"

cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT INT TERM

# Copy application bundle preserving code signatures, permissions, and extended attributes
echo "==> Staging application bundle..."
if command -v ditto >/dev/null 2>&1; then
    ditto "$APP_PATH" "$STAGING_DIR/$APP_BASENAME"
else
    cp -R -p "$APP_PATH" "$STAGING_DIR/$APP_BASENAME"
fi

xattr -cr "$STAGING_DIR/$APP_BASENAME" 2>/dev/null || true
codesign --verify --deep --strict "$STAGING_DIR/$APP_BASENAME"

# Create symlink to /Applications for drag-and-drop installation
echo "==> Creating /Applications symlink for drag-and-drop..."
ln -s /Applications "$STAGING_DIR/Applications"

# Ensure target directory exists and remove existing DMG if present
mkdir -p "$(dirname "$DMG_PATH")"
rm -f "$DMG_PATH"

echo "==> Generating compressed DMG ($VOL_NAME)..."

# Try native hdiutil create first.
# If running in a sandboxed or restricted environment without raw disk device access,
# fallback to hdiutil makehybrid + hdiutil convert.
if ! hdiutil create -volname "$VOL_NAME" -srcfolder "$STAGING_DIR" -ov -format UDZO "$DMG_PATH" 2>/dev/null; then
    echo "==> 'hdiutil create' restricted by environment, using makehybrid + convert fallback..."
    TEMP_RAW="$WORK_DIR/hybrid_raw.dmg"
    hdiutil makehybrid -hfs -hfs-volume-name "$VOL_NAME" -o "$TEMP_RAW" "$STAGING_DIR" >/dev/null
    hdiutil convert "$TEMP_RAW" -format UDZO -o "$DMG_PATH" -ov >/dev/null
    rm -f "$TEMP_RAW"
fi

# Verify the generated DMG image
echo "==> Verifying DMG checksum and validity..."
hdiutil verify "$DMG_PATH"

DMG_SIZE="$(du -h "$DMG_PATH" | cut -f1 | tr -d ' ')"
echo ""
echo "========================================================"
echo "  Successfully created DMG installer!"
echo "  Path:        $DMG_PATH"
echo "  Size:        $DMG_SIZE"
echo "  Volume Name: $VOL_NAME"
echo "  Contents:    $APP_BASENAME, Applications -> /Applications"
echo "========================================================"
echo "To mount and inspect:"
echo "    open \"$DMG_PATH\""

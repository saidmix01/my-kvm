#!/usr/bin/env bash
# Compila my-kvm en modo release y genera dist/my-kvm.app y dist/my-kvm-<versión>.dmg.
#
# Uso:   ./scripts/package-macos.sh              (para la arquitectura de este Mac)
#        ./scripts/package-macos.sh --universal  (Intel + Apple Silicon; necesita ambos targets de rustup)
set -euo pipefail

cd "$(dirname "$0")/.."

if [ "$(uname -s)" != "Darwin" ]; then
    echo "Este script solo funciona en macOS." >&2
    exit 1
fi

VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')"
APP="dist/my-kvm.app"
DMG="dist/my-kvm-${VERSION}.dmg"

if [ "${1:-}" = "--universal" ]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    cargo build --release --target aarch64-apple-darwin
    cargo build --release --target x86_64-apple-darwin
    mkdir -p target/universal
    lipo -create \
        target/aarch64-apple-darwin/release/my-kvm \
        target/x86_64-apple-darwin/release/my-kvm \
        -output target/universal/my-kvm
    BIN="target/universal/my-kvm"
else
    cargo build --release
    BIN="target/release/my-kvm"
fi

rm -rf dist
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/my-kvm"
cp assets/icons/macos/my-kvm.icns "$APP/Contents/Resources/my-kvm.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>my-kvm</string>
    <key>CFBundleDisplayName</key><string>my-kvm</string>
    <key>CFBundleIdentifier</key><string>com.mykvm.app</string>
    <key>CFBundleExecutable</key><string>my-kvm</string>
    <key>CFBundleIconFile</key><string>my-kvm</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${VERSION}</string>
    <key>CFBundleVersion</key><string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>my-kvm usa la red local para encontrar y conectarse a tus otros equipos.</string>
</dict>
</plist>
PLIST

# Firma local (sin cuenta de desarrollador): hace que macOS trate el paquete como una app normal.
codesign --force --deep --sign - "$APP"

STAGE="dist/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "my-kvm" -srcfolder "$STAGE" -ov -format UDZO "$DMG"
rm -rf "$STAGE"

echo
echo "Listo:"
echo "  $APP"
echo "  $DMG"

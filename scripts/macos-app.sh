#!/bin/sh
# Assemble VeriPort.app, which a user opens with a double click.
#
#   scripts/macos-app.sh <directory with the built veriport and veriport-ui> <output directory>
#
# The app carries everything VeriPort itself needs: both programs and the Claude Code plugin. Claude Code and
# Rust are installed from the app's Setup tab.
#
# The app is signed ad hoc. For a download that opens without a Gatekeeper warning it has to be signed with an
# Apple Developer ID and notarized: set CODESIGN_IDENTITY to sign with one, then notarize the result.
set -eu

if [ $# -lt 2 ]; then
    sed -n '2,4p' "$0" >&2
    exit 2
fi
built=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/.."

app="$out/VeriPort.app"
if [ -e "$app" ]; then
    echo "macos-app.sh: $app already exists; remove it or choose another output directory" >&2
    exit 1
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$built/veriport" "$built/veriport-ui" "$app/Contents/MacOS/"
cp -R .claude-plugin agents skills hooks scripts pi examples LICENSE "$app/Contents/Resources/"
cp crates/veriport-ui/icon/VeriPort.icns "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>VeriPort</string>
    <key>CFBundleDisplayName</key><string>VeriPort</string>
    <key>CFBundleIdentifier</key><string>org.ai4s-yb.veriport</string>
    <key>CFBundleExecutable</key><string>veriport-ui</string>
    <key>CFBundleIconFile</key><string>VeriPort</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
codesign --force --sign "${CODESIGN_IDENTITY:--}" "$app/Contents/MacOS/veriport"
codesign --force --sign "${CODESIGN_IDENTITY:--}" "$app"
codesign --verify --strict "$app"
echo "$app"

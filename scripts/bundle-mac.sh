#!/bin/sh
# Builds dist/Drift.app. Needs Rust (https://rustup.rs) and Xcode's command line
# tools, and Python 3.10 or newer for the Servo engine. With --no-servo the app
# is 12 MB instead of about 125, and every page uses the Mac's own engine.
set -e
cd "$(dirname "$0")/.."
cargo build --release
servo_dir="${SERVO_TARGET_DIR:-$PWD/servo/target}"
if [ "$1" != "--no-servo" ]; then
  (cd servo && CARGO_TARGET_DIR="$servo_dir" cargo build --release)
fi
bin="${CARGO_TARGET_DIR:-target}/release/drift"
app=dist/Drift.app/Contents
rm -rf dist/Drift.app
mkdir -p "$app/MacOS" "$app/Resources"
cp "$bin" "$app/MacOS/drift"
ditto -x -k assets/ublock-lite.zip "$app/Resources/ublock-lite"
if [ "$1" != "--no-servo" ]; then
  cp "$servo_dir/release/drift-servo" "$app/MacOS/drift-servo"
  codesign --force --sign - "$app/MacOS/drift-servo"
fi
set_dir=$(mktemp -d)
mkdir "$set_dir/icon.iconset"
sips -s format png assets/icon.svg --out "$set_dir/icon.png" >/dev/null
for n in 16 32 128 256 512; do
  sips -z $n $n "$set_dir/icon.png" --out "$set_dir/icon.iconset/icon_${n}x$n.png" >/dev/null
  sips -z $((n * 2)) $((n * 2)) "$set_dir/icon.png" --out "$set_dir/icon.iconset/icon_${n}x$n@2x.png" >/dev/null
done
iconutil -c icns "$set_dir/icon.iconset" -o "$app/Resources/icon.icns"
rm -rf "$set_dir"
cat > "$app/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Drift</string>
<key>CFBundleIdentifier</key><string>dev.drift.browser</string>
<key>CFBundleExecutable</key><string>drift</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSAppTransportSecurity</key><dict><key>NSAllowsArbitraryLoadsInWebContent</key><true/></dict>
<key>NSCameraUsageDescription</key><string>A website you are visiting wants to use the camera.</string>
<key>NSMicrophoneUsageDescription</key><string>A website you are visiting wants to use the microphone.</string>
</dict></plist>
P
codesign --force --sign - dist/Drift.app
echo "Built dist/Drift.app"

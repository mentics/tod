#!/bin/sh
# Build tod-zgx into a macOS .app whose Info.plist claims the tod:// scheme, so
# clicking a tod://node/<id> link anywhere opens (or raises) this app.
# usage: scripts/zgx-app.sh [out-dir] [-- extra cargo args]   (default out-dir: .local/agent/scratchpad/zgx-app)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$root/.local/agent/scratchpad/zgx-app}
[ "$#" -gt 0 ] && shift
[ "${1:-}" = "--" ] && shift
cargo build --release --locked --manifest-path "$root/frontends/tod-zgx/Cargo.toml" "$@"
app="$out/tod-zgx.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$root/frontends/tod-zgx/target/release/tod-zgx" "$app/Contents/MacOS/tod-zgx"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.cofactr.tod.zgx</string>
<key>CFBundleName</key><string>tod ZGX</string>
<key>CFBundleExecutable</key><string>tod-zgx</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>0</string>
<key>NSHighResolutionCapable</key><true/>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>tod link</string>
<key>CFBundleURLSchemes</key><array><string>tod</string></array>
</dict></array>
</dict></plist>
PLIST
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app"
echo "$app"

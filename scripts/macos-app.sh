#!/bin/sh
# Build tod into a macOS .app whose Info.plist claims the tod:// scheme, so
# clicking a tod://node/<id> link anywhere opens (or raises) this app.
# usage: scripts/macos-app.sh [out-dir] [-- extra cargo args]   (default out-dir: .local/agent/scratchpad/macos-app)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$root/.local/agent/scratchpad/macos-app}
[ "$#" -gt 0 ] && shift
[ "${1:-}" = "--" ] && shift
cargo build --release --locked --manifest-path "$root/Cargo.toml" -p tod -p tod-cli --no-default-features "$@"
app="$out/tod.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
target=${CARGO_TARGET_DIR:-$root/target}/release
# The daemon and the CLI, which the app looks for beside itself, and the
# documents and skills they give agents.
cp "$target/tod" "$target/tod-agentd" "$target/tod-cli" "$app/Contents/MacOS/"
cp -R "$target/process" "$target/media" "$target/skills" "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.cofactr.tod</string>
<key>CFBundleName</key><string>tod</string>
<key>CFBundleExecutable</key><string>tod</string>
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

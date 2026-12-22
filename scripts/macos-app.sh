#!/usr/bin/env bash
# Build tod into a macOS .app whose Info.plist claims the tod:// scheme, so
# clicking a tod://node/<id> link anywhere opens (or raises) this app.
# scripts/install.sh installs the same app; this one is for trying a build.
# usage: scripts/macos-app.sh [out-dir] [-- extra cargo args]   (default out-dir: .local/agent/scratchpad/macos-app)
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/lib/macos-app.sh"
out="${1:-$root/.local/agent/scratchpad/macos-app}"
[[ $# -eq 0 ]] || shift
[[ "${1:-}" != "--" ]] || shift
cargo build --release --locked --manifest-path "$root/Cargo.toml" -p tod -p tod-cli --no-default-features "$@"
app="$out/tod.app"
rm -rf "${out:?}/tod.app"
make_macos_app "$app" "${CARGO_TARGET_DIR:-$root/target}/release" "" tod tod-agentd tod-cli
"$LSREGISTER" -f "$app"
echo "$app"

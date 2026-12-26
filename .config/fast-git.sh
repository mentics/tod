#!/bin/sh
# macOS's /usr/bin/git is a launcher that looks up the developer tools' git on
# every call and takes about three times as long. Tests start tens of thousands,
# so they get the git it would have run.
set -eu
[ "$(command -v git)" = /usr/bin/git ] || exit 0
dir="$(cd "$(dirname "$0")/.." && pwd)/target/test-git"
mkdir -p "$dir"
ln -sfn "$(xcrun -f git)" "$dir/git"
echo "PATH=$dir:$PATH" >> "$NEXTEST_ENV"

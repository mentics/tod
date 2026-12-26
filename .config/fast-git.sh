#!/bin/sh
# Makes git cheap for tests, which run many short commands on repositories
# thrown away afterwards.
set -eu
dir="$(cd "$(dirname "$0")/.." && pwd)/target/test-git"
mkdir -p "$dir/template/hooks" "$dir/template/info"

# Nothing is flushed to disk, no maintenance starts after a fetch or a push,
# and a new repository gets no sample hooks. Everything else is git as it is.
cat >> "$NEXTEST_ENV" <<END
GIT_TEMPLATE_DIR=$dir/template
GIT_CONFIG_COUNT=3
GIT_CONFIG_KEY_0=core.fsync
GIT_CONFIG_VALUE_0=none
GIT_CONFIG_KEY_1=gc.auto
GIT_CONFIG_VALUE_1=0
GIT_CONFIG_KEY_2=maintenance.auto
GIT_CONFIG_VALUE_2=false
END

# macOS's /usr/bin/git is a launcher that looks up the developer tools' git on
# every call and takes about three times as long, so tests get the git it would
# have run. The link's folder must not be called `bin`: Apple's git would then
# look for its other programs beside it.
[ "$(command -v git)" = /usr/bin/git ] || exit 0
ln -sfn "$(xcrun -f git)" "$dir/git"
echo "PATH=$dir:$PATH" >> "$NEXTEST_ENV"

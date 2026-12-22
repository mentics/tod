# Sourced by scripts/macos-app.sh and scripts/install.sh: makes tod.app, and
# puts it in place of what an earlier install left. Works in the system's bash
# 3.2. Every step that fails stops the caller (`set -e`, or `die` saying why).

TOD_BUNDLE_ID=com.cofactr.tod # `APP_ID` in crates/tod-ui/src/link.rs
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
# The line that marks a launcher as ours, so an upgrade may replace it.
LAUNCHER_MARK="# Written by tod's scripts/install.sh: runs the program inside the app."

die() {
    echo "error: $*" >&2
    exit 1
}

plist_value() { # <app> <key>; nothing when the app or the key is not there
    [[ -f "$1/Contents/Info.plist" ]] || return 0
    /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist" 2>/dev/null || true
}

app_version() { # <app>
    local version commit
    version="$(plist_value "$1" CFBundleShortVersionString)"
    commit="$(plist_value "$1" TodCommit)"
    echo "${version:-(no version)}${commit:+, commit $commit}"
}

# make_macos_app <app> <release-dir> <sandbox-dir or ''> <program>...
#
# Programs go in Contents/MacOS. tod finds its documents beside the running
# program, but macOS signs everything in that folder as code, so the documents
# are in Contents/Resources and Contents/MacOS has a link to each.
make_macos_app() {
    local app="$1" release="$2" sandbox="$3"
    shift 3
    local contents="$app/Contents" repo name size version build commit iconset
    repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
    [[ ! -e "$app" ]] || die "$app already exists"
    mkdir -p "$contents/MacOS" "$contents/Resources"

    for name in "$@"; do
        [[ -f "$release/$name" ]] || die "$name was not built: $release/$name is not there"
        cp "$release/$name" "$contents/MacOS/$name"
    done
    for name in process media skills; do
        [[ -d "$release/$name" ]] || die "the $name documents were not built: $release/$name is not there"
        cp -R "$release/$name" "$contents/Resources/$name"
        ln -s "../Resources/$name" "$contents/MacOS/$name"
    done
    if [[ -n "$sandbox" ]]; then
        mkdir "$contents/Resources/sandbox"
        for name in tod-relay tod-supervisor tod-orchestrator tod-cli tod-watchdog; do
            [[ -f "$sandbox/$name" ]] || die "sandbox/$name was not built: $sandbox/$name is not there"
            cp "$sandbox/$name" "$contents/Resources/sandbox/$name"
        done
        ln -s ../Resources/sandbox "$contents/MacOS/sandbox"
    fi

    # The icon: every size from assets/icon, none scaled.
    iconset="$(mktemp -d)/tod.iconset"
    mkdir "$iconset"
    for size in 16 32 128 256 512; do
        cp "$repo/assets/icon/png/tod-$size.png" "$iconset/icon_${size}x$size.png"
        if [[ $size == 512 ]]; then
            cp "$repo/assets/icon/tod.png" "$iconset/icon_512x512@2x.png"
        else
            cp "$repo/assets/icon/png/tod-$((size * 2)).png" "$iconset/icon_${size}x$size@2x.png"
        fi
    done
    iconutil -c icns -o "$contents/Resources/tod.icns" "$iconset"
    rm -r "$(dirname "${iconset:?}")"

    version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$repo/crates/tod/Cargo.toml" | head -1)"
    [[ -n "$version" ]] || die "crates/tod/Cargo.toml has no version"
    # Apple wants a build number that only grows; the commit says which build it is.
    build="$(git -C "$repo" rev-list --count HEAD)"
    commit="$(git -C "$repo" describe --always --dirty --exclude='*')"
    cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundleIdentifier</key><string>$TOD_BUNDLE_ID</string>
<key>CFBundleName</key><string>tod</string>
<key>CFBundleExecutable</key><string>tod</string>
<key>CFBundleIconFile</key><string>tod</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$build</string>
<key>TodCommit</key><string>$commit</string>
<key>NSHighResolutionCapable</key><true/>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>tod link</string>
<key>CFBundleURLSchemes</key><array><string>tod</string></array>
</dict></array>
</dict></plist>
PLIST
    plutil -lint -s "$contents/Info.plist"

    # Ad-hoc: enough to run on the machine it was built on. The programs first,
    # then the bundle, which seals them and the documents.
    for name in "$@"; do
        [[ $name == tod ]] || codesign --force --sign - --identifier "$TOD_BUNDLE_ID.$name" "$contents/MacOS/$name"
    done
    codesign --force --sign - "$app"
    codesign --verify --strict --deep "$app"
}

# Says where an app finds its documents, and stops unless that is inside it.
check_macos_app() { # <app>
    local said line
    said="$(env -u TOD_PROCESS_ROOT -u TOD_SKILLS_ROOT -u TOD_MEDIA_ROOT -u TOD_PROGRAM_DIR \
        "$1/Contents/MacOS/tod" --verify-process-bundle)" || die "$1 does not run, or does not find its documents"
    while IFS= read -r line; do
        [[ "$line" == *"=$1/"* ]] || die "$1 reads documents from somewhere else: $line"
    done <<< "$said"
    echo "$said"
}

is_app_link() { # <path>: a link an install made into the app
    [[ -L "$1" && "$(readlink "$1")" == */tod.app/Contents/MacOS/* ]]
}

# What is at a command's path: `program` (a bare install's), `launcher` (ours),
# `none`, or `other`, which an install must not touch.
installed_kind() { # <path>
    if [[ ! -e "$1" && ! -L "$1" ]]; then
        echo none
    elif is_app_link "$1" || { [[ -f "$1" ]] && grep -qxF -- "$LAUNCHER_MARK" "$1"; }; then
        echo launcher
    elif [[ -f "$1" && "$(file -bL "$1")" == *Mach-O* ]]; then
        echo program
    else
        echo other
    fi
}

# Stopped between the two renames, the app that was there goes back first.
discard_staging() {
    if [[ -e "$TOD_STAGING/old.app" && ! -e "$TOD_APP" ]]; then
        mv "$TOD_STAGING/old.app" "$TOD_APP" ||
            { echo "error: the app that was at $TOD_APP is in $TOD_STAGING/old.app" >&2; return; }
        echo "Put back $TOD_APP as it was" >&2
    fi
    rm -rf "${TOD_STAGING:?}"
}

# install_macos_app <release-dir> <sandbox-dir or ''> <app-dir> <command-dir> <program>...
#
# Puts tod.app in <app-dir> and, in <command-dir>, a launcher for each program
# people run in a shell. A launcher and not a link: a program started through a
# link looks for its neighbors beside the link. Sets TOD_APP.
install_macos_app() {
    local release="$1" sandbox="$2" app_dir="$3" command_dir="$4"
    shift 4
    local app name kind id target old="" bare=0
    mkdir -p "$app_dir" && [[ -w "$app_dir" ]] ||
        die "cannot write to $app_dir. Choose another folder for the app, such as --app-dir ~/Applications"
    app_dir="$(cd "$app_dir" && pwd -P)"
    mkdir -p "$command_dir"
    command_dir="$(cd "$command_dir" && pwd -P)"
    app="$app_dir/tod.app"
    [[ "$command_dir/" != "$app/"* ]] || die "$command_dir is inside the app; choose a folder outside it for the commands"

    # Everything that could refuse the install is checked before anything changes.
    if [[ -e "$app" || -L "$app" ]]; then
        id="$(plist_value "$app" CFBundleIdentifier)"
        [[ "$id" == "$TOD_BUNDLE_ID" ]] ||
            die "$app is not this app (its identifier is '${id:-none}'). Move it away, or choose another folder with --app-dir"
        old="$(app_version "$app")"
    fi
    for name in tod tod-cli tod-agentd tod-sandbox tod-zed-shim; do
        kind="$(installed_kind "$command_dir/$name")"
        [[ $kind != other ]] || die "$command_dir/$name is not something tod installed. Move it away, or choose another folder"
        [[ $name != tod || $kind != program ]] || bare=1
    done

    # Made and checked beside its destination, then swapped in by a rename.
    TOD_STAGING="$(mktemp -d "$app_dir/.tod-install.XXXXXX")"
    TOD_APP="$app"
    trap discard_staging EXIT
    make_macos_app "$TOD_STAGING/tod.app" "$release" "$sandbox" "$@"
    check_macos_app "$TOD_STAGING/tod.app" > /dev/null
    if [[ -n "$old" ]]; then
        mv "$app" "$TOD_STAGING/old.app"
    fi
    mv "$TOD_STAGING/tod.app" "$app" || die "could not put the new app at $app"
    [[ -z "$old" ]] || echo "Replaced $app ($old)"
    echo "Installed $app ($(app_version "$app"))"
    check_macos_app "$app"

    for name in tod tod-cli tod-sandbox; do
        kind="$(installed_kind "$command_dir/$name")"
        target="$app/Contents/MacOS/$name"
        if [[ ! -f "$target" ]]; then
            if [[ $kind == launcher ]]; then
                rm -f "${command_dir:?}/${name:?}"
                echo "Removed $command_dir/$name (this install has no $name)"
            elif [[ $kind == program ]]; then
                echo "Left $command_dir/$name, an older build (this install has no $name)"
            fi
            continue
        fi
        printf "#!/bin/sh\n%s\nexec '%s' \"\$@\"\n" "$LAUNCHER_MARK" "$(printf %s "$target" | sed "s/'/'\\\\''/g")" > "$TOD_STAGING/$name"
        chmod 755 "$TOD_STAGING/$name"
        mv -f "$TOD_STAGING/$name" "$command_dir/$name"
        if [[ $kind == program ]]; then
            echo "Replaced the program $command_dir/$name with a launcher for the app's"
        else
            echo "Installed $command_dir/$name (runs the app's)"
        fi
    done

    # What else a bare install put there becomes a link into the app: a daemon it
    # started still looks there until it is replaced, and so may the user's links.
    for name in tod-agentd tod-zed-shim process media skills sandbox; do
        target="$command_dir/$name"
        is_app_link "$target" || [[ $bare == 1 && -e "$target" ]] || continue
        if [[ ! -e "$app/Contents/MacOS/$name" ]]; then
            if is_app_link "$target"; then
                rm -f "${command_dir:?}/${name:?}"
                echo "Removed the link $target (this install has no $name)"
            else
                echo "Left $target, from an older build (this install has no $name)"
            fi
            continue
        fi
        rm -rf "${command_dir:?}/${name:?}"
        ln -s "$app/Contents/MacOS/$name" "$target"
        [[ $bare == 0 ]] || echo "Replaced $target with a link into the app"
    done
    discard_staging
    trap - EXIT
}

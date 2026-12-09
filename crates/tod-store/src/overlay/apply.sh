#!/bin/sh
# Consume the rendered archive in the current worktree. Each Git directory
# gets its own exclude file so linked worktrees keep independent visibility.
set -eu
stage=$1
state=$2
root=$(pwd -P)
tab=$(printf '\t')

die() { printf '%s\n' "$*" >&2; exit 1; }
git_for_overlay() { git -c safe.directory='*' --literal-pathspecs "$@"; }
relative_file() {
    if [ "$repo" = . ]; then printf '%s' "$rel"; else printf '%s/%s' "$repo" "$rel"; fi
}
enter_repo() {
    cd "$root"
    if [ "$repo" != . ]; then cd "$repo"; fi
    [ "$(git_for_overlay rev-parse --show-prefix)" = "" ] || die "$repo is not an initialized overlay repository"
}
verify_components() {
    component=$1
    while :; do
        [ ! -L "$component" ] || die "$component is a symlink in an overlay path"
        case "$component" in */*) component=${component%/*} ;; *) break ;; esac
    done
}
private_exclude() {
    here=$(git_for_overlay rev-parse --absolute-git-dir)
    isolated="$here/tod-overlay-ignore"
    if [ ! -f "$isolated" ]; then
        previous=$(git_for_overlay config --path --get core.excludesFile || test "$?" = 1)
        if [ -z "$previous" ]; then previous="${XDG_CONFIG_HOME:-$HOME/.config}/git/ignore"; fi
        if [ -f "$previous" ]; then cat "$previous" > "$isolated"; else : > "$isolated"; fi
        git_for_overlay config extensions.worktreeConfig true
        git_for_overlay config --worktree core.excludesFile "$isolated"
    fi
    # Leading slash anchors paths. Escape the pattern metacharacters Git uses.
    escaped=$(printf '%s' "$rel" | sed 's/[][?* !#\\]/\\&/g')
    if ! grep -Fxq -- "/$escaped" "$isolated"; then printf '\n/%s\n' "$escaped" >> "$isolated"; fi
}

if [ -d "$state" ]; then
    [ "$(cat "$state/commit")" = "$(cat "$stage/commit")" ] ||
        die "lift the current project guidance overlay before applying a new one"
else
    managed="$stage/managed"
    while IFS="$tab" read -r repo action rel; do
        full=$(relative_file)
        cd "$root"
        verify_components "$full"
        enter_repo
        flags=$(git_for_overlay ls-files -v -- "$rel")
        if [ -n "$flags" ]; then
            case "$flags" in H\ *) ;; *) die "cannot overlay $full with nonstandard index flags" ;; esac
            [ -z "$(git_for_overlay status --porcelain -- "$rel")" ] || die "cannot overlay modified $full"
            kind=tracked
        else
            [ ! -e "$rel" ] || die "cannot overlay an existing untracked path $full"
            kind=new
        fi
        printf '%s\t%s\t%s\t%s\n' "$repo" "$action" "$rel" "$kind" >> "$managed"
    done < "$stage/paths"
    touch "$managed"
    mv "$stage" "$state"
fi

while IFS="$tab" read -r repo action rel kind; do
    full=$(relative_file)
    cd "$root"
    verify_components "$full"
    enter_repo
    if [ "$kind" = tracked ]; then
        git_for_overlay update-index --skip-worktree -- "$rel"
    elif [ "$action" = copy ]; then
        private_exclude
    fi
    if [ "$action" = copy ]; then
        case "$rel" in */*) mkdir -p "${rel%/*}" ;; esac
        cp "$state/files/$full" "$rel"
    else
        rm -f "$rel"
    fi
done < "$state/managed"
cp "$state/commit" "$state/applied.new"
mv "$state/applied.new" "$state/applied"

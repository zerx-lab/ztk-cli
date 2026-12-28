#!/bin/sh
# Removes ztk from the agents and from this machine:
#
#   curl -fsSL https://github.com/zerx-lab/ztk-cli/releases/latest/download/uninstall.sh | sh
#
# ZTK_INSTALL_DIR  the folder it was installed in, ~/.local/bin by default
set -eu

fail() {
    echo "ztk: $*" >&2
    exit 1
}

remove_from_path() {
    for profile in "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.profile" \
        "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/ztk.fish"; do
        grep -q '# added by ztk$' "$profile" 2>/dev/null || continue
        rest=$(mktemp)
        grep -v '# added by ztk$' "$profile" >"$rest" || :
        # Written, not renamed: the profile may be a link.
        cat "$rest" >"$profile"
        rm -f "$rest"
        # Most likely the installer created it.
        if [ ! -s "$profile" ] && [ ! -L "$profile" ]; then rm -f "$profile"; fi
        echo "Removed $1 from the PATH in $profile"
    done
}

main() {
    dir=${ZTK_INSTALL_DIR:-$HOME/.local/bin}
    [ -x "$dir/ztk" ] || fail "there is no ztk in $dir; set ZTK_INSTALL_DIR to the folder it is in"
    dir=$(cd "$dir" && pwd)

    # A hook left behind would call a program that is gone.
    "$dir/ztk" uninstall || fail "a hook could not be removed, so ztk stays; correct that file and try again"
    rm -f "$dir/ztk"
    echo "Removed $dir/ztk"
    # Other programs in the folder still need it on the PATH.
    if [ -z "$(ls -A "$dir")" ]; then
        remove_from_path "$dir"
    fi
    echo
    echo "Your records and settings are still here; delete these folders if you do not need them:"
    echo "  ${ZTK_HOME:-$HOME/.ztk}"
    echo "  ${XDG_CONFIG_HOME:-$HOME/.config}/ztk"
}

main

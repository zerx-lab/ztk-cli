#!/bin/sh
# Installs ztk on macOS or Linux, or updates it:
#
#   curl -fsSL https://github.com/zerx-lab/ztk-cli/releases/latest/download/install.sh | sh
#
# ZTK_INSTALL_DIR  folder for the program, ~/.local/bin by default
# ZTK_RELEASE_URL  where to download from: another release, or a mirror
set -eu

fail() {
    echo "ztk: $*" >&2
    exit 1
}

fetch() {
    if command -v curl >/dev/null; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif command -v wget >/dev/null; then
        wget -qO "$2" "$1"
    else
        fail "curl or wget is needed"
    fi || fail "cannot download $1"
}

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

target() {
    system=$(uname -s)
    machine=$(uname -m)
    # A shell under Rosetta calls an Apple silicon machine x86_64.
    if [ "$system" = Darwin ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
        machine=arm64
    fi
    case $system-$machine in
        Darwin-arm64) echo aarch64-apple-darwin ;;
        Darwin-x86_64) echo x86_64-apple-darwin ;;
        Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-musl ;;
        Linux-x86_64 | Linux-amd64) echo x86_64-unknown-linux-musl ;;
        *) fail "there is no build for $system on $machine" ;;
    esac
}

# uninstall.sh removes the lines that end in "# added by ztk".
add_to_path() {
    line="export PATH=\"$1:\$PATH\" # added by ztk"
    case ${SHELL:-} in
        */zsh) profile=${ZDOTDIR:-$HOME}/.zshrc ;;
        */fish)
            profile=${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/ztk.fish
            line="fish_add_path --global \"$1\" # added by ztk"
            ;;
        */bash)
            if [ "$(uname -s)" = Linux ]; then
                profile=$HOME/.bashrc
            elif [ -f "$HOME/.bash_profile" ]; then
                profile=$HOME/.bash_profile
            else
                profile=$HOME/.profile
            fi
            ;;
        *) profile=$HOME/.profile ;;
    esac
    if ! grep -qxF "$line" "$profile" 2>/dev/null; then
        mkdir -p "$(dirname "$profile")"
        # The last line of the file may lack its newline.
        if [ -s "$profile" ] && [ -n "$(tail -c 1 "$profile")" ]; then echo >>"$profile"; fi
        echo "$line" >>"$profile"
    fi
    echo "Added $1 to the PATH in $profile. Open a new terminal to use it."
}

# Called on the last line, so a download that breaks off runs nothing.
main() {
    release=${ZTK_RELEASE_URL:-https://github.com/zerx-lab/ztk-cli/releases/latest/download}
    dir=${ZTK_INSTALL_DIR:-$HOME/.local/bin}
    target=$(target)
    archive=ztk-$target.tar.gz

    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    echo "Downloading $archive"
    fetch "$release/$archive" "$temp/$archive"
    fetch "$release/SHA256SUMS" "$temp/SHA256SUMS"
    wanted=$(awk -v name="$archive" '$2 == name { print $1 }' "$temp/SHA256SUMS")
    [ -n "$wanted" ] || fail "SHA256SUMS does not list $archive"
    [ "$(sha256 "$temp/$archive")" = "$wanted" ] || fail "the checksum of $archive is wrong; nothing was installed"
    tar -xzf "$temp/$archive" -C "$temp"

    mkdir -p "$dir"
    dir=$(cd "$dir" && pwd)
    # Renamed into place: a ztk that is running keeps its own file.
    cp "$temp/ztk" "$dir/.ztk.$$"
    chmod 755 "$dir/.ztk.$$"
    mv -f "$dir/.ztk.$$" "$dir/ztk"
    version=$("$dir/ztk" --version) || fail "$dir/ztk does not run on this machine"
    echo "Installed $version in $dir"

    case :$PATH: in
        *":$dir:"*)
            first=$(command -v ztk)
            [ "$first" = "$dir/ztk" ] || echo "Note: \`ztk\` runs $first, which comes earlier on the PATH."
            ;;
        *) add_to_path "$dir" ;;
    esac
    echo
    echo "Next:"
    echo "  ztk login      sign in to the ranking service"
    echo "  ztk install    add ztk to the agents on this machine; again after an update"
}

main

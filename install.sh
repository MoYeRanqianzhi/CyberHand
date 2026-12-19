#!/bin/sh
# Install just the selected programs. Never source a downloaded file or
# expand archive paths into the user's bin directory.
set -eu

fail() { printf '%s\n' "$*" >&2; exit 1; }
usage='Usage: sh install.sh [cli|harness|both] [--version vX.Y.Z] [--dir DIR] [--from DIR] [--force]'
selection=both
case "${1-}" in
    ''|-*) ;;
    *) selection=$1; shift ;;
esac
dir=$HOME/.local/bin
from=
tag=
force=no
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version|--dir|--from)
            [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$usage"
            case "$1" in
                --version) tag=$2 ;;
                --dir) dir=$2 ;;
                --from) from=$2 ;;
            esac
            shift 2 ;;
        --force) force=yes; shift ;;
        --help|-h) printf '%s\n' "$usage"; exit 0 ;;
        *) fail "$usage" ;;
    esac
done
case "$selection" in
    cli) programs=cyberhand ;;
    harness) programs=cyberhand-harness ;;
    both) programs='cyberhand cyberhand-harness' ;;
    *) fail "$usage" ;;
esac
[ "$(uname -sm)" = 'Linux x86_64' ] || fail 'The prebuilt archive requires x86-64 Linux with glibc.'
case "$dir" in /*) ;; *) dir=$PWD/$dir ;; esac
case "$from" in ''|/*) ;; *) from=$PWD/$from ;; esac
mkdir -p -- "$dir"
stage=$(mktemp -d "$dir/.cyberhand.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM

# Resolve the stable version once, then pin every download to that tag.
# A local directory with SHA256SUMS and the selected archives works offline.
releases=https://github.com/MoYeRanqianzhi/CyberHand/releases
download() {
    curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 "$1" -o "$2"
}
if [ -z "$tag" ] && [ -z "$from" ]; then
    latest=$(curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
        -o /dev/null -w '%{url_effective}' "$releases/latest")
    tag=${latest##*/}
fi
[ -n "$tag" ] || fail 'Specify --version when installing from a local directory.'
case "$tag" in v*) ;; *) tag=v$tag ;; esac
case "$tag" in *[!0-9a-z.-]*) fail 'Invalid version' ;; esac
printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$' || fail 'Invalid version'
fetch() {
    if [ -n "$from" ]; then
        cp -- "$from/$1" "$stage/$1"
    else
        download "$releases/download/$tag/$1" "$stage/$1"
    fi
}

# Check every requested archive before changing any installed command.
# Only extract the named member to stdout, ignoring links and other paths.
fetch SHA256SUMS
for program in $programs; do
    base=$program-$tag-x86_64-unknown-linux-gnu
    file=$base.tar.gz
    fetch "$file"
    expected=$(awk -v name="$file" '$2 == name { print $1 }' "$stage/SHA256SUMS")
    actual=$(sha256sum < "$stage/$file")
    [ "$expected" = "${actual%% *}" ] || fail "SHA256 mismatch for $file"
    tar -xOzf "$stage/$file" "$base/$program" > "$stage/$program"
    chmod 755 "$stage/$program"
    [ "$("$stage/$program" --version)" = "$program ${tag#v}" ] || fail "Unexpected version for $program"
done

# Use the same relative links as a Cargo installation. Stage them alongside
# the executables so conflicts fail before an existing install is changed.
"$stage/$program" install-aliases >/dev/null
for program in $programs; do
    alias_name=ch
    if [ "$program" = cyberhand-harness ]; then alias_name=chh; fi
    if [ -L "$dir/$alias_name" ]; then
        [ "$(readlink "$dir/$alias_name")" = "$program" ] || fail "Existing alias at $dir/$alias_name"
    elif [ -e "$dir/$alias_name" ]; then
        fail "Existing command at $dir/$alias_name"
    fi
    path=$dir/$program
    [ ! -L "$path" ] || fail "Refusing to replace a symlink at $path"
    if [ -e "$path" ]; then
        [ -f "$path" ] || fail "Expected a regular file at $path"
        [ "$force" = yes ] || cmp -s "$stage/$program" "$path" || fail "Use --force to replace $path"
    fi
done
for program in $programs; do
    mv -fT -- "$stage/$program" "$dir/$program"
done
for name in ch chh; do
    if [ -L "$stage/$name" ] && [ ! -L "$dir/$name" ]; then
        mv -T -- "$stage/$name" "$dir/$name"
    fi
done
printf 'Installed %s %s in %s\n' "$selection" "$tag" "$dir"
case ":$PATH:" in *":$dir:"*) ;; *) printf 'Add %s to PATH to use these commands.\n' "$dir" ;; esac

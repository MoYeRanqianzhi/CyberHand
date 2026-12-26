#!/bin/sh
# Install only the selected programs into a per-user bin directory.
set -eu

fail() { printf '%s\n' "$*" >&2; exit 1; }
usage='Usage: sh install.sh [cli|harness|both] [--cpu auto|v1|v2|v3|v4] [--version vX.Y.Z] [--dir DIR] [--from DIR] [--force]'
selection=both
cpu=auto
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
        --cpu|--version|--dir|--from)
            [ "$#" -ge 2 ] && [ -n "$2" ] || fail "$usage"
            case "$1" in
                --cpu) cpu=$2 ;;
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
[ "$(uname -sm)" = 'Linux x86_64' ] || fail 'The prebuilt programs require x86-64 Linux with glibc.'
case "$cpu" in auto|v[1-4]) ;; *) fail "$usage" ;; esac
case "$dir" in /*) ;; *) dir=$PWD/$dir ;; esac
case "$from" in ''|/*) ;; *) from=$PWD/$from ;; esac
mkdir -p -- "$dir"
stage=$(mktemp -d "$dir/.cyberhand.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM

# Resolve the latest release once, then pin every download to that tag.
# A local directory with SHA256SUMS and the selected programs works offline.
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

# Use the same verification for the temporary CPU detector and the programs.
# No downloaded code runs before its exact release filename and hash match.
verified() {
    fetch "$1"
    expected=$(awk -v name="$1" '$2 == name { print $1 }' "$stage/SHA256SUMS")
    actual=$(sha256sum < "$stage/$1")
    [ "$expected" = "${actual%% *}" ] || fail "SHA256 mismatch for $1"
    chmod 755 "$stage/$1"
}
fetch SHA256SUMS
probe=cyberhand-cpu-linux-x64
# A baseline-only offline copy needs no detector. For higher levels even an
# explicit selection must be supported by the processor and the OS.
if [ "$cpu" = auto ] && [ -n "$from" ] && [ ! -f "$from/$probe" ]; then cpu=v1; fi
if [ "$cpu" != v1 ]; then
    verified "$probe"
    supported=$("$stage/$probe")
    case "$supported" in v[1-4]) ;; *) fail 'Invalid CPU level' ;; esac
    if [ "$cpu" = auto ]; then cpu=$supported; fi
    [ "${cpu#v}" -le "${supported#v}" ] || fail "This machine supports $supported, requested $cpu"
fi
suffix=
if [ "$cpu" != v1 ]; then suffix=-$cpu; fi
for program in $programs; do
    asset=$program-linux-x64$suffix
    verified "$asset"
    mv -- "$stage/$asset" "$stage/$program"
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
printf 'Installed %s %s (x86-64-%s) in %s\n' "$selection" "$tag" "$cpu" "$dir"
case ":$PATH:" in *":$dir:"*) ;; *) printf 'Add %s to PATH to use these commands.\n' "$dir" ;; esac

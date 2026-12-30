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
case "$cpu" in auto|v[1-4]) ;; *) fail "$usage" ;; esac
case "$(uname -sm)" in
    'Linux x86_64') platform=linux-x64 ;;
    'Darwin arm64'|'Darwin x86_64')
        # A translated shell reports x86_64 even on Apple Silicon. The
        # installed programs run independently, so prefer the native slice.
        [ "$(uname -r | cut -d. -f1)" -ge 23 ] || fail 'CyberHand requires macOS 14 or later.'
        [ "$cpu" = auto ] || fail 'CPU levels are only available on Linux and Windows.'
        if [ "$(uname -m)" = arm64 ] || [ "$(sysctl -in sysctl.proc_translated 2>/dev/null || :)" = 1 ]; then
            platform=macos-arm64
        else
            platform=macos-x64
        fi
        cpu=v1 ;;
    *) fail 'Expected x86-64 Linux (glibc) or macOS 14+ (Apple Silicon or Intel).' ;;
esac
case "$dir" in /*) ;; *) dir=$PWD/$dir ;; esac
case "$from" in ''|/*) ;; *) from=$PWD/$from ;; esac
mkdir -p -- "$dir"
stage=$(mktemp -d "$dir/.cyberhand.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM

# Resolve the latest release once, then pin every download to that tag.
# A local directory with the matching manifest and programs works offline.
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

# A release can be complete on one Mac architecture while the other is
# waiting for a runner. The two manifests are written last, independently,
# without replacing SHA256SUMS for Windows and Linux. Older tags include
# Mac binaries in the main manifest, including in offline installations.
manifest=SHA256SUMS
case "$platform" in
    macos-*)
        if [ -n "$from" ] && [ -f "$from/SHA256SUMS-$platform" ]; then
            manifest=SHA256SUMS-$platform
            fetch "$manifest"
        else
            fetch "$manifest"
            if ! awk -v file="cyberhand-$platform" '$2 == file { found=1 } END { exit !found }' "$stage/$manifest"; then
                manifest=SHA256SUMS-$platform
                fetch "$manifest" || fail "Cannot get $manifest for $tag. Check that the $platform build is available or select an earlier release with --version."
            fi
        fi ;;
    *) fetch "$manifest" ;;
esac

# Use the same verification for the temporary CPU detector and the programs.
# No downloaded code runs before its exact release filename and hash match.
verified() {
    fetch "$1"
    expected=$(awk -v name="$1" '$2 == name { print $1 }' "$stage/$manifest")
    case "$platform" in
        macos-*) actual=$(shasum -a 256 < "$stage/$1") ;;
        *) actual=$(sha256sum < "$stage/$1") ;;
    esac
    [ "$expected" = "${actual%% *}" ] || fail "SHA256 mismatch for $1"
    chmod 755 "$stage/$1"
}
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
    asset=$program-$platform$suffix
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
# BSD mv lacks GNU -T. Refuse directory targets and never follow a
# directory symlink when renaming the verified file within this prefix.
install_file() {
    case "$platform" in
        macos-*)
            [ ! -d "$2" ] || fail "Refusing to replace directory $2"
            mv -fh "$1" "$2" ;;
        *) mv -fT -- "$1" "$2" ;;
    esac
}
for program in $programs; do
    install_file "$stage/$program" "$dir/$program"
done
for name in ch chh; do
    if [ -L "$stage/$name" ] && [ ! -L "$dir/$name" ]; then
        install_file "$stage/$name" "$dir/$name"
    fi
done
build=$platform
if [ "$platform" = linux-x64 ]; then build=x86-64-$cpu; fi
printf 'Installed %s %s (%s) in %s\n' "$selection" "$tag" "$build" "$dir"
case ":$PATH:" in *":$dir:"*) ;; *) printf 'Add %s to PATH to use these commands.\n' "$dir" ;; esac

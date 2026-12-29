#!/usr/bin/env bash
# All three entry packages share a small, host-specific CPU detector. npm can
# select OS/CPU/libc dependencies, but all four x86-64 levels have cpu=x64.
# Pin the exact bytes of each possible selection in the entry package.
set -euo pipefail
version=${1#v}
out=$PWD/target/dist
work=$(mktemp -d "$PWD/target/npm.XXXXXXXX")

# Mac binaries share the two entry packages' trusted publishers. Use a
# numeric first prerelease identifier so these architecture-only builds
# sort below alpha, beta, rc and stable in a normal npm version range.
core=${version%%-*}
channel=${version#"$core"}
mac_version=$core-0${channel/-/.}

pack() {
    local archive=${2:-$1-$version}
    (cd "$work/$1" && npm pack --ignore-scripts --pack-destination "$out")
    test -s "$out/$archive.tgz"
}

for component in cpu cli harness; do
    name=cyberhand-$component
    program=$name
    if [[ $component == cli ]]; then program=cyberhand; fi
    # All packages share the license and repository. The detector has
    # neither user-facing commands nor its own install scripts.
    template=npm/$component/package.json
    tiers=("" -v2 -v3 -v4)
    if [[ $component == cpu ]]; then
        template=npm/cli/package.json
        tiers=("")
    fi
    for target in linux-x64-gnu win32-x64 darwin-x64 darwin-arm64; do
        platform=linux-x64
        extension=
        if [[ $target == win32-x64 ]]; then platform=windows-x64; extension=.exe; fi
        # Each Mac architecture has one native build and no detector.
        # Keep this list separate so the four x86 levels stay intact.
        builds=("${tiers[@]}")
        if [[ $target == darwin-* ]]; then
            if [[ $component == cpu ]]; then continue; fi
            platform=macos-${target#darwin-}
            builds=("")
        fi
        # Windows names include the toolchain for the detector and CLI.
        # Harness keeps its existing win32-x64 package family.
        package_target=$target
        if [[ $target == win32-x64 && $component != harness ]]; then package_target+=-msvc; fi
        for tier in "${builds[@]}"; do
            package=$name-$package_target$tier
            # The staging key also identifies the hash in the entry
            # manifest, even when multiple versions share a registry name.
            registry_name=$package
            registry_version=$version
            if [[ $target == darwin-* ]]; then
                registry_name=$name
                registry_version=$mac_version.$target
            fi
            stage=$work/$package
            mkdir -p "$stage/bin"
            cp LICENSE "$stage/"
            file=$program$extension
            asset=$out/$program-$platform$tier$extension
            cp "$asset" "$stage/bin/$file"
            chmod 755 "$stage/bin/$file"
            # A native package is also directly installable without scripts.
            # A .cmd waits for the Windows GUI to return metadata and status.
            command=$file
            if [[ $component != cpu ]]; then
                cp docs/native-notices.txt "$stage/"
                if [[ $component == harness && $target == win32-x64 ]]; then
                    command=$program.cmd
                    printf '@"%%~dp0%s" %%*\r\n' "$file" > "$stage/bin/$command"
                fi
            fi
            jq --arg version "$registry_version" --arg package "$registry_name" --arg target "$target" \
               --arg command "bin/$command" --arg component "$component" --arg level "x86-64${tier:--v1}" '
                ($target | split("-")) as $parts | .bin as $bin |
                (if $parts[0] == "linux" then "Linux (glibc)"
                 elif $parts[0] == "darwin" then "macOS" else "Windows" end) as $os |
                (if $component == "cli" then "CLI" else "Harness" end) as $app |
                {name: $package, version: $version, license, repository,
                 description: (if $component == "cpu" then "CyberHand x86-64 CPU detector for " + $os
                               else "CyberHand " + $app + " for " + $os + " " +
                                    (if $parts[0] == "darwin" then $parts[1] else $level end) end),
                 os: [$parts[0]], cpu: [$parts[1]]} |
                if $parts[0] == "linux" then .libc = ["glibc"] else . end |
                if $component == "cpu" then . else .bin = ($bin | map_values($command)) end
            ' < "$template" > "$stage/package.json"
            printf '%s %s\n' "$package" "$(sha256sum < "$asset" | cut -d' ' -f1)" >> "$work/$component.sha256"
            archive=$registry_name-$registry_version
            pack "$package" "$archive"
            # Verify even the levels above the runner's CPU without ever
            # executing those builds on an incompatible host.
            tar -xOf "$out/$archive.tgz" "package/bin/$file" | cmp - "$asset"
        done
    done
done

# npm links only the top-level package's commands on a global install.
# Compose the combined entry from the same manifests, guides and digests
# as the single-component entries, without nesting two more installers.
entry() {
    local name=$1 stage=$work/$1 component program
    local templates=()
    shift
    mkdir -p "$stage/bin" "$stage/skills"
    cp npm/install.cjs README.md LICENSE docs/native-notices.txt "$stage/"
    for component in "$@"; do
        templates+=("npm/$component/package.json")
        cat "$work/$component.sha256" >> "$work/$name.sha256"
        cp -R ".agents/skills/cyberhand-$component" "$stage/skills/"
        # Each pair of names has one bin target. On Unix preinstall
        # replaces the batch command with the binary before npm links it.
        program=cyberhand
        if [[ $component == harness ]]; then program=cyberhand-harness; fi
        printf '@"%%~dp0%s.exe" %%*\r\n' "$program" > "$stage/bin/$program.cmd"
    done
    jq -s --arg name "$name" --arg version "$version" --rawfile cpu "$work/cpu.sha256" \
        --rawfile native "$work/$name.sha256" '
        def hashes: split("\n") | map(select(length > 0) | split(" ") |
            {key: .[0], value: .[1]}) | from_entries;
        (map(.bin) | add) as $commands | .[0] | .bin = $commands |
        if $name == "cyberhand" then
            .name = $name | .description = "CyberHand CLI and desktop Harness for Windows, macOS and Linux"
        else . end |
        .version = $version | .optionalDependencies = ($cpu | hashes | map_values($version)) |
        .cyberhandSha256 = (($cpu + $native) | hashes)
    ' "${templates[@]}" > "$stage/package.json"
    pack "$name"
}

entry cyberhand-cli cli
entry cyberhand-harness harness
entry cyberhand cli harness

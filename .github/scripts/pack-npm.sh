#!/usr/bin/env bash
# The two entry packages share a small, host-specific CPU detector. npm can
# select OS/CPU/libc dependencies, but all four x86-64 levels have cpu=x64.
# Pin the exact bytes of each possible selection in the entry package.
set -euo pipefail
version=${1#v}
out=$PWD/target/dist
work=$(mktemp -d "$PWD/target/npm.XXXXXXXX")

pack() {
    (cd "$work/$1" && npm pack --ignore-scripts --pack-destination "$out")
    test -s "$out/$1-$version.tgz"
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
    for target in linux-x64-gnu win32-x64; do
        platform=linux-x64
        extension=
        if [[ $target == win32-x64 ]]; then platform=windows-x64; extension=.exe; fi
        for tier in "${tiers[@]}"; do
            package=$name-$target$tier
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
            jq --arg version "$version" --arg package "$package" --arg target "$target" \
               --arg command "bin/$command" --arg component "$component" --arg level "x86-64${tier:--v1}" '
                ($target | split("-")) as $parts | .bin as $bin |
                (if $parts[0] == "linux" then "Linux (glibc)" else "Windows" end) as $os |
                (if $component == "cli" then "CLI" else "Harness" end) as $app |
                {name: $package, version: $version, license, repository,
                 description: (if $component == "cpu" then "CyberHand x86-64 CPU detector for " + $os
                               else "CyberHand " + $app + " for " + $os + " " + $level end),
                 os: [$parts[0]], cpu: [$parts[1]]} |
                if $parts[0] == "linux" then .libc = ["glibc"] else . end |
                if $component == "cpu" then . else .bin = ($bin | map_values($command)) end
            ' < "$template" > "$stage/package.json"
            printf '%s %s\n' "$package" "$(sha256sum < "$asset" | cut -d' ' -f1)" >> "$work/$component.sha256"
            pack "$package"
            # Verify even the levels above the runner's CPU without ever
            # executing those builds on an incompatible host.
            tar -xOf "$out/$package-$version.tgz" "package/bin/$file" | cmp - "$asset"
        done
    done
    if [[ $component == cpu ]]; then continue; fi

    stage=$work/$name
    mkdir -p "$stage/bin" "$stage/skills"
    cp npm/install.cjs README.md LICENSE docs/native-notices.txt "$stage/"
    cp -R ".agents/skills/$name" "$stage/skills/"
    # Both aliases have one bin target. The Linux installer replaces the
    # batch command with the ELF before npm links the public command names.
    printf '@"%%~dp0%s.exe" %%*\r\n' "$program" > "$stage/bin/$program.cmd"
    jq --arg version "$version" --rawfile cpu "$work/cpu.sha256" \
        --rawfile native "$work/$component.sha256" '
        def hashes: split("\n") | map(select(length > 0) | split(" ") |
            {key: .[0], value: .[1]}) | from_entries;
        .version = $version | .optionalDependencies = ($cpu | hashes | map_values($version)) |
        .cyberhandSha256 = (($cpu + $native) | hashes)
    ' < "$template" > "$stage/package.json"
    pack "$name"
done

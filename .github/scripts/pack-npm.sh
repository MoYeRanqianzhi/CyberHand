#!/usr/bin/env bash
# Package the already tested Windows and Linux downloads. Selecting one of
# them during npm install avoids a separate download or a runtime wrapper.
set -euo pipefail
tag=$1
out=$PWD/target/dist
for component in cli harness; do
    name=cyberhand-$component
    program=cyberhand
    if [[ $component == harness ]]; then program=cyberhand-harness; fi
    stage=$(mktemp -d "$PWD/target/npm-$component.XXXXXXXX")
    mkdir "$stage/bin" "$stage/skills"
    cp "npm/$component/package.json" npm/install.cjs README.md LICENSE docs/native-notices.txt "$stage/"
    cp -R ".agents/skills/$name" "$stage/skills/"
    windows=$program-$tag-x86_64-pc-windows-msvc
    linux=$program-$tag-x86_64-unknown-linux-gnu
    unzip -p "$out/$windows.zip" "$windows/$program.exe" > "$stage/bin/$program.exe"
    # MSYS can resolve the extensionless name to the existing .exe.
    # A separate suffix keeps both inputs distinct during staging.
    tar -xOzf "$out/$linux.tar.gz" "$linux/$program" > "$stage/bin/$program.linux"
    chmod 755 "$stage/bin/$program.linux" "$stage/bin/$program.exe"
    if [[ $component == harness ]]; then
        # npm's PowerShell shim returns immediately for a GUI .exe, losing
        # metadata output and exit codes. A batch file waits for the GUI.
        printf '%s\r\n' '@"%~dp0cyberhand-harness.exe" %*' > "$stage/bin/$program.cmd"
    fi
    (
        cd "$stage"
        npm pkg set "version=${tag#v}"
        npm pack --ignore-scripts --pack-destination "$out"
    )
    test -s "$out/$name-${tag#v}.tgz"
done

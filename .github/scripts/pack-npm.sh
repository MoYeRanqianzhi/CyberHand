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
    # Keep both native downloads distinct until the postinstall hook
    # selects one. npm's command shims target the Windows filenames.
    cp "$out/$program-linux-x64" "$stage/bin/$program.linux"
    cp "$out/$program-windows-x64.exe" "$stage/bin/$program.exe"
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

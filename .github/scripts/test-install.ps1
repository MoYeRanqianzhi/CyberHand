# Run the documented commands from independent prefixes, including paths
# with spaces. Keep npm and all other runtimes off PATH during each smoke test.
param([string] $Tag, [string] $Registry)
$ErrorActionPreference = 'Stop'
$version = $Tag.Substring(1)
$dist = (Resolve-Path 'target/dist').Path
$extension = if ($IsWindows) { '.exe' } else { '' }
$assetSuffix = if ($IsWindows) { '-windows-x64.exe' } else { '-linux-x64' }
$root = [IO.Directory]::CreateTempSubdirectory('cyberhand installs ').FullName
$programs = @{
    cli = @('cyberhand', 'ch')
    harness = @('cyberhand-harness', 'chh')
}

function Test-CyberHandCommands($Bin, $Components, $NpmRoot) {
    $pathBefore = $env:PATH
    $profileBefore = $env:USERPROFILE
    $homeBefore = $env:HOME
    try {
        $env:PATH = $Bin
        $env:HOME = $env:USERPROFILE = $Bin
        foreach ($component in $programs.Keys) {
            $program, $short = $programs[$component]
            if ($component -notin $Components) {
                if ((Get-Command $program, $short -ErrorAction SilentlyContinue)) { throw "Unexpected $program or $short" }
                continue
            }
            if (Test-Path -LiteralPath "$Bin/$short.exe") { throw "Duplicate $short.exe" }
            $installed = "$Bin/$program$extension"
            if ($NpmRoot) {
                $package = "$NpmRoot/node_modules/cyberhand-$component"
                $files = @(Get-ChildItem -LiteralPath "$package/bin" -File)
                # A Windows GUI also has a small batch file to wait for its
                # exit. All other files must be the one platform binary.
                $native = @($files | Where-Object Length -GT 1024)
                if ($native.Count -ne 1 -or $files.Name -contains "$program.linux") { throw "Unexpected files in $package/bin" }
                $installed = $native[0].FullName
                if (-not (Test-Path "$package/skills/cyberhand-$component/SKILL.md")) { throw "Missing npm skill for $component" }
            }
            # Both installers must deliver exactly the bytes verified for
            # this platform, even when npm renames the Linux executable.
            if ((Get-FileHash -LiteralPath $installed).Hash -ne (Get-FileHash -LiteralPath "$dist/$program$assetSuffix").Hash) {
                throw "Installed program differs from the release asset at $installed"
            }
            foreach ($command in $program, $short) {
                $reported = (& $command --version | Out-String).Trim()
                if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $version") { throw "Unexpected $command version $reported" }
            }
            & $short skill install $component | Out-String
            if ($LASTEXITCODE -ne 0) { throw "Cannot install skill from $short" }
            $skill = "$Bin/.agents/skills/cyberhand-$component"
            if (-not (Test-Path "$skill/agents/openai.yaml") -or -not (Test-Path "$skill/SKILL.md")) { throw "Incomplete $skill" }
        }
    } finally {
        $env:PATH = $pathBefore
        $env:HOME = $homeBefore
        $env:USERPROFILE = $profileBefore
    }
    if ($IsWindows) {
        # Use Git for Windows' shell explicitly. The system bash.exe can
        # open WSL, which has a different PATH and command lookup policy.
        $bash = Join-Path (git --exec-path) '../../../bin/bash.exe'
        foreach ($component in $Components) {
            $program, $short = $programs[$component]
            $reported = & $bash -c 'export PATH="$(cygpath -u "$1"):/usr/bin"; "$2" --version' _ $Bin $short
            if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $version") { throw "Git Bash cannot run $short" }
        }
    }
}

# A damaged second download must leave even the valid first command uninstalled.
$broken = (New-Item -ItemType Directory -Path "$root/broken").FullName
$rejected = "$root/rejected"
Copy-Item -LiteralPath "$dist/SHA256SUMS", "$dist/cyberhand$assetSuffix" -Destination $broken
Set-Content -LiteralPath "$broken/cyberhand-harness$assetSuffix" -Value 'truncated'
$expected = "SHA256 mismatch for cyberhand-harness$assetSuffix"
if ($IsWindows) {
    try {
        & "$dist/install.ps1" -From $broken -Version $Tag -Dir $rejected
        throw 'Accepted damaged program'
    } catch {
        if ($_.Exception.Message -cne $expected) { throw }
    }
} else {
    $message = sh "$dist/install.sh" --from $broken --version $Tag --dir $rejected 2>&1
    if ($LASTEXITCODE -eq 0 -or "$message" -cne $expected) { throw "Expected $expected, got $message" }
}
if (Get-ChildItem -LiteralPath $rejected -Force) { throw 'Partial installation after checksum failure' }

foreach ($selection in 'cli', 'harness', 'both') {
    $components = if ($selection -eq 'both') { 'cli', 'harness' } else { $selection }
    $bin = Join-Path $root "direct $selection"
    if ($IsWindows) {
        & "$dist/install.ps1" $selection -From $dist -Version $Tag -Dir $bin
    } else {
        sh "$dist/install.sh" $selection --from $dist --version $Tag --dir $bin
        if ($LASTEXITCODE -ne 0) { throw 'Direct installation failed' }
    }
    Test-CyberHandCommands $bin $components

    $prefix = (New-Item -ItemType Directory -Path "$root/npm $selection").FullName
    # A fresh Unix prefix lacks the lib directory npm inspects before
    # resolving global packages. Windows uses the prefix itself.
    if (-not $IsWindows) { [void](New-Item -ItemType Directory -Path "$prefix/lib") }
    $names = @($components | ForEach-Object { "cyberhand-$_" })
    $allow = $names -join ','
    npm install --global --prefix $prefix --registry $Registry --no-audit --no-fund --fetch-retries=0 `
        --strict-allow-scripts "--allow-scripts=$allow" @names
    if ($LASTEXITCODE -ne 0) { throw "npm install failed for $selection" }
    if ($IsWindows) {
        Test-CyberHandCommands $prefix $components $prefix
    } else {
        Test-CyberHandCommands "$prefix/bin" $components "$prefix/lib"
    }
}

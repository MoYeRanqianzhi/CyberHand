# Run the documented commands from independent prefixes, including paths
# with spaces. Keep npm and all other runtimes off PATH during each smoke test.
param([string] $Tag, [string] $Registry, [string] $Cpu, [string] $Platform)
$ErrorActionPreference = 'Stop'
$version = $Tag.Substring(1)
$dist = (Resolve-Path 'target/dist').Path
$extension = if ($IsWindows) { '.exe' } else { '' }
$level = if ($Cpu -eq 'v1') { '' } else { "-$Cpu" }
$probe = "cyberhand-cpu-$Platform$extension"
$root = [IO.Directory]::CreateTempSubdirectory('cyberhand installs ').FullName
$programs = @{
    cli = @('cyberhand', 'ch')
    harness = @('cyberhand-harness', 'chh')
}

# The Windows native pair uses two different suffixes. On macOS the
# architecture is a registry tag, not part of the installed directory.
function Get-CyberHandNativePackage($Component) {
    if ($IsMacOS) { return "cyberhand-$Component" }
    if (-not $IsWindows) { return "cyberhand-$Component-linux-x64-gnu$level" }
    if ($Component -eq 'cli') { return "cyberhand-cli-win32-x64-msvc$level" }
    return "cyberhand-harness-win32-x64$level"
}

function Test-CyberHandCommands($Bin, $Components, $NpmRoot, $Tier = $level, [switch] $Native, [switch] $Bundle) {
    $pathBefore = $env:PATH
    $profileBefore = $env:USERPROFILE
    $homeBefore = $env:HOME
    try {
        $env:PATH = $Bin
        $env:HOME = $env:USERPROFILE = $Bin
        if (Test-Path -LiteralPath "$Bin/$probe") { throw 'CPU detector left on PATH' }
        foreach ($component in $programs.Keys) {
            $program, $short = $programs[$component]
            if ($component -notin $Components) {
                if ((Get-Command $program, $short -ErrorAction SilentlyContinue)) { throw "Unexpected $program or $short" }
                continue
            }
            if (Test-Path -LiteralPath "$Bin/$short.exe") { throw "Duplicate $short.exe" }
            $installed = "$Bin/$program$extension"
            if ($NpmRoot) {
                $name = if ($Bundle) { 'cyberhand' } elseif ($Native) { Get-CyberHandNativePackage $component } else { "cyberhand-$component" }
                $package = "$NpmRoot/node_modules/$name"
                # Both commands must share the one verified application.
                # The CPU detector is small and never installed on PATH.
                $installed = if ($Native -or $IsWindows) { "$package/bin/$program$extension" } else { "$package/bin/$program.cmd" }
                $binaries = @(Get-ChildItem -LiteralPath $package -File -Recurse | Where-Object Length -GT 1MB)
                $expectedCount = if ($Bundle) { 2 } else { 1 }
                if ($binaries.Count -ne $expectedCount -or [IO.Path]::GetFullPath($installed) -notin $binaries.FullName) {
                    throw "Unexpected native files in $package"
                }
                if (-not $Native -and -not (Test-Path "$package/skills/cyberhand-$component/SKILL.md")) {
                    throw "Missing npm skill for $component"
                }
                if (-not (Test-Path -LiteralPath "$package/native-notices.txt")) { throw "Missing notices for $component" }
            }
            # The script and npm must deliver the same verified bytes.
            if ((Get-FileHash -LiteralPath $installed).Hash -ne (Get-FileHash -LiteralPath "$dist/$program-$Platform$Tier$extension").Hash) {
                throw "Installed program differs from the release asset at $installed"
            }
            foreach ($command in $program, $short) {
                $reported = (& $command --version | Out-String).Trim()
                if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $version") { throw "Unexpected $command version $reported" }
                if ($IsWindows) {
                    $reported = & $env:ComSpec /d /c "$command --version"
                    if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $version") { throw "cmd cannot run $command" }
                }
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

# Reject a damaged detector before starting it. A damaged second program
# must also leave even the valid first command uninstalled.
$broken = (New-Item -ItemType Directory -Path "$root/broken").FullName
$rejected = "$root/rejected"
Copy-Item -LiteralPath "$dist/SHA256SUMS", "$dist/cyberhand-$Platform$extension" -Destination $broken
$damaged = @("cyberhand-harness-$Platform$extension")
if (-not $IsMacOS) { $damaged += $probe }
foreach ($file in $damaged) {
    Set-Content -LiteralPath "$broken/$file" -Value 'truncated'
    $expected = "SHA256 mismatch for $file"
    if ($IsWindows) {
        try {
            & "$dist/install.ps1" -From $broken -Version $Tag -Dir $rejected
            throw 'Accepted damaged download'
        } catch {
            if ($_.Exception.Message -cne $expected) { throw }
        }
    } else {
        $message = sh "$dist/install.sh" --from $broken --version $Tag --dir $rejected 2>&1
        if ($LASTEXITCODE -eq 0 -or "$message" -cne $expected) { throw "Expected $expected, got $message" }
    }
    if (Get-ChildItem -LiteralPath $rejected -Force) { throw 'Partial installation after checksum failure' }
}

# Explicit selections must work up to the detected level. Above that level
# the installer must refuse before starting an incompatible application.
$levels = if (-not $IsMacOS) { 'v1', 'v2', 'v3', 'v4' }
foreach ($choice in $levels) {
    $bin = Join-Path $root "pinned $choice"
    $expected = "This machine supports $Cpu, requested $choice"
    if ($IsWindows) {
        try {
            & "$dist/install.ps1" both -Cpu $choice -From $dist -Version $Tag -Dir $bin
        } catch {
            if ($choice -le $Cpu -or $_.Exception.Message -cne $expected) { throw }
            continue
        }
    } else {
        $message = sh "$dist/install.sh" both --cpu $choice --from $dist --version $Tag --dir $bin 2>&1
        if ($LASTEXITCODE -ne 0) {
            if ($choice -le $Cpu -or "$message" -cne $expected) { throw "$message" }
            continue
        }
    }
    if ($choice -gt $Cpu) { throw "Accepted unsupported $choice" }
    $tier = if ($choice -eq 'v1') { '' } else { "-$choice" }
    Test-CyberHandCommands $bin @('cli', 'harness') -Tier $tier
}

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

    # The combined package must work on its own. Installing the two
    # independent entries together or both native packages with scripts
    # disabled must still expose the same four commands.
    $variants = if ($selection -eq 'both') { 'bundle', 'separate', 'native' } else { 'separate' }
    foreach ($variant in $variants) {
        $prefix = (New-Item -ItemType Directory -Path "$root/npm $selection $variant").FullName
        # A fresh Unix prefix lacks the lib directory npm inspects before
        # resolving global packages. Windows uses the prefix itself.
        if (-not $IsWindows) { [void](New-Item -ItemType Directory -Path "$prefix/lib") }
        $native = $variant -eq 'native'
        $bundle = $variant -eq 'bundle'
        # Splat an array even for one package. Splatting a scalar string
        # would pass each character to npm as a separate package name.
        $names = @(
            if ($bundle) { 'cyberhand' }
            elseif ($native) {
                $components | ForEach-Object {
                    $name = Get-CyberHandNativePackage $_
                    if ($IsMacOS) { "$name@darwin-$($Platform.Split('-')[1])" } else { $name }
                }
            }
            else { $components | ForEach-Object { "cyberhand-$_" } }
        )
        $options = @('--global', '--prefix', $prefix, '--registry', $Registry, '--cache', "$root/npm-cache",
            '--no-audit', '--no-fund', '--fetch-retries=0')
        if ($native) {
            $options += '--ignore-scripts'
        } else {
            $options += '--strict-allow-scripts', '--include=optional', "--allow-scripts=$($names -join ',')"
        }
        npm install @options @names
        if ($LASTEXITCODE -ne 0) { throw "npm install failed for $names" }
        if ($IsWindows) {
            Test-CyberHandCommands $prefix $components $prefix -Native:$native -Bundle:$bundle
        } else {
            Test-CyberHandCommands "$prefix/bin" $components "$prefix/lib" -Native:$native -Bundle:$bundle
        }
    }
}

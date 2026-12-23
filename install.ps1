# Install per user without changing the PowerShell profile or the global PATH.
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [ValidateSet('cli', 'harness', 'both')]
    [string] $Component = 'both',
    [ValidateSet('auto', 'v1', 'v2', 'v3', 'v4')]
    [string] $Cpu = 'auto',
    [string] $Version,
    # Match the per-user command directory used by the Unix installer.
    # Use the profile root so a Git Bash HOME override cannot split installs.
    [string] $Dir = (Join-Path $env:USERPROFILE '.local\bin'),
    [string] $From,
    [switch] $Force
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT' -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'The prebuilt programs require x86-64 Windows.'
}
$programs = switch ($Component) {
    'cli' { 'cyberhand' }
    'harness' { 'cyberhand-harness' }
    'both' { 'cyberhand'; 'cyberhand-harness' }
}
$releases = 'https://github.com/MoYeRanqianzhi/CyberHand/releases'
if (-not $Version) {
    if ($From) { throw 'Specify -Version when installing from a local directory.' }
    $Version = (Invoke-RestMethod 'https://api.github.com/repos/MoYeRanqianzhi/CyberHand/releases/latest').tag_name
}
if ($Version -cnotmatch '\Av?[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?\z') { throw 'Invalid version' }
$Version = $Version.TrimStart('v')
$tag = "v$Version"

# Download the exact version selected above, even if a new release appears
# in the meantime. A directory of release assets supports offline installs.
function Get-CyberHandAsset([string] $Name) {
    $file = Join-Path $stage $Name
    if ($From) {
        Copy-Item -LiteralPath (Join-Path $From $Name) -Destination $file
    } else {
        Invoke-WebRequest -UseBasicParsing -Uri "$releases/download/$tag/$Name" -OutFile $file
    }
    return $file
}

function Get-VerifiedCyberHandAsset([string] $Name) {
    $file = Get-CyberHandAsset $Name
    $digest = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    if ($checksums -notcontains "$digest  $Name") { throw "SHA256 mismatch for $Name" }
    return $file
}

$Dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Dir)
[void][IO.Directory]::CreateDirectory($Dir)
$stage = (New-Item -ItemType Directory -Path (Join-Path $Dir ".cyberhand.$([IO.Path]::GetRandomFileName())")).FullName
try {
    # Verify the platform-specific release name before giving the download
    # the stable command name expected by the aliases.
    $checksums = Get-Content -LiteralPath (Get-CyberHandAsset 'SHA256SUMS')
    # The baseline works without a detector, including offline. Check the
    # host before trying any higher level, even when requested explicitly.
    $probe = 'cyberhand-cpu-windows-x64.exe'
    $Cpu = $Cpu.ToLowerInvariant()
    if ($Cpu -eq 'auto' -and $From -and -not (Test-Path -LiteralPath (Join-Path $From $probe))) { $Cpu = 'v1' }
    if ($Cpu -ne 'v1') {
        $detector = Get-VerifiedCyberHandAsset $probe
        $supported = & $detector
        if ($LASTEXITCODE -ne 0 -or $supported -isnot [string] -or $supported -cnotmatch '^v[1-4]$') {
            throw 'Invalid CPU level'
        }
        if ($Cpu -eq 'auto') { $Cpu = $supported }
        if ($Cpu -gt $supported) { throw "This machine supports $supported, requested $Cpu" }
    }
    $suffix = if ($Cpu -eq 'v1') { '' } else { "-$Cpu" }
    foreach ($program in $programs) {
        $name = "$program-windows-x64$suffix.exe"
        $download = Get-VerifiedCyberHandAsset $name
        $exe = Join-Path $stage "$program.exe"
        Move-Item -LiteralPath $download -Destination $exe

        # Capture stdout so PowerShell also waits for the GUI executable.
        $reported = (& $exe --version | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $Version") { throw "Unexpected version for $program" }
    }

    # The native installer generates the same small command files as Cargo.
    # Check all conflicts first. Even -Force never takes over a short name.
    $null = & $exe install-aliases | Out-String
    if ($LASTEXITCODE -ne 0) { throw 'Alias installation failed' }
    $pending = @()
    # Only the chosen applications and their aliases leave staging. Git
    # Bash resolves the short names without a file extension.
    foreach ($file in Get-ChildItem -LiteralPath $stage -File | Where-Object {
        ($_.Extension -eq '.exe' -and $_.BaseName -in $programs) -or $_.Name -in 'ch', 'chh', 'ch.cmd', 'chh.cmd'
    }) {
        $target = Join-Path $Dir $file.Name
        if ($file.Extension -eq '.cmd') {
            foreach ($ext in 'exe', 'com', 'bat', 'ps1') {
                $other = Join-Path $Dir "$($file.BaseName).$ext"
                if (Test-Path -LiteralPath $other) { throw "Existing command at $other" }
            }
        }
        if (Test-Path -LiteralPath $target) {
            $existing = Get-Item -LiteralPath $target -Force
            if ($existing.PSIsContainer -or ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw "Expected a regular file at $target"
            }
            if ((Get-FileHash -LiteralPath $target).Hash -eq (Get-FileHash -LiteralPath $file.FullName).Hash) { continue }
            if ($file.Extension -ne '.exe') { throw "Existing command at $target" }
            if (-not $Force) { throw "Use -Force to replace $target" }
        }
        $pending += $file
    }
    foreach ($file in $pending) {
        Move-Item -LiteralPath $file.FullName -Destination (Join-Path $Dir $file.Name) -Force:($Force -and $file.Extension -eq '.exe')
    }
    Write-Output "Installed $Component $tag (x86-64-$Cpu) in $Dir"
    if (($env:PATH -split ';') -notcontains $Dir) { Write-Output "Add $Dir to PATH to use these commands." }
} finally {
    # Only remove the private staging directory created inside this destination.
    if ([IO.Path]::GetDirectoryName($stage) -eq $Dir.TrimEnd('\') -and [IO.Path]::GetFileName($stage) -like '.cyberhand.*') {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}

# Install per user without changing the PowerShell profile or the global PATH.
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [ValidateSet('cli', 'harness', 'both')]
    [string] $Component = 'both',
    [string] $Version,
    [string] $Dir = (Join-Path $env:LOCALAPPDATA 'CyberHand\bin'),
    [string] $From,
    [switch] $Force
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT' -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'The prebuilt archive requires x86-64 Windows.'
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

$Dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Dir)
[void][IO.Directory]::CreateDirectory($Dir)
$stage = (New-Item -ItemType Directory -Path (Join-Path $Dir ".cyberhand.$([IO.Path]::GetRandomFileName())")).FullName
try {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $checksums = Get-Content -LiteralPath (Get-CyberHandAsset 'SHA256SUMS')
    foreach ($program in $programs) {
        $base = "$program-$tag-x86_64-pc-windows-msvc"
        $name = "$base.zip"
        $archive = Get-CyberHandAsset $name
        $digest = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
        if ($checksums -notcontains "$digest  $name") { throw "SHA256 mismatch for $name" }

        # Never let paths inside the zip select a destination on this machine.
        $exe = Join-Path $stage "$program.exe"
        $zip = [IO.Compression.ZipFile]::OpenRead($archive)
        try {
            $entry = $zip.GetEntry("$base/$program.exe")
            if (-not $entry) { throw "Missing $program.exe in $name" }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $exe)
        } finally {
            $zip.Dispose()
        }
        # Capture stdout so PowerShell also waits for the GUI executable.
        $reported = (& $exe --version | Out-String).Trim()
        if ($LASTEXITCODE -ne 0 -or $reported -cne "$program $Version") { throw "Unexpected version for $program" }
    }

    # The native installer generates the same small command files as Cargo.
    # Check all conflicts first. Even -Force never takes over a short name.
    $null = & $exe install-aliases | Out-String
    if ($LASTEXITCODE -ne 0) { throw 'Alias installation failed' }
    $pending = @()
    # Git Bash resolves the short names without a file extension.
    foreach ($file in Get-ChildItem -LiteralPath $stage -File | Where-Object {
        $_.Extension -in '.exe', '.cmd' -or $_.Name -in 'ch', 'chh'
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
    Write-Output "Installed $Component $tag in $Dir"
    if (($env:PATH -split ';') -notcontains $Dir) { Write-Output "Add $Dir to PATH to use these commands." }
} finally {
    # Only remove the private staging directory created inside this destination.
    if ([IO.Path]::GetDirectoryName($stage) -eq $Dir.TrimEnd('\') -and [IO.Path]::GetFileName($stage) -like '.cyberhand.*') {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}

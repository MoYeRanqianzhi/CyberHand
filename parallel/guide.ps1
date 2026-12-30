# Render timing guides for the picture department. Only the envelopes go
# into the waveform shot. No synthetic voice is used in the music master.
# Code points keep this script compatible with Windows PowerShell 5.1,
# which assumes the local code page on BOM-less UTF-8 files.
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech
$out = Join-Path $PSScriptRoot "../.cache/hands/guides"
New-Item -ItemType Directory -Force -Path $out | Out-Null
$speaker = [System.Speech.Synthesis.SpeechSynthesizer]::new()
try {
    foreach ($lang in "zh","en") {
        $words = Get-Content -Encoding UTF8 -LiteralPath (Join-Path $PSScriptRoot "launch-kit.json") -Raw | ConvertFrom-Json
        $speaker.SelectVoice($(if ($lang -eq "en") { "Microsoft Zira Desktop" } else { "Microsoft Huihui Desktop" }))
        $speaker.Rate = -1
        $speaker.SetOutputToWaveFile((Join-Path $out "$lang.wav"))
        $speaker.Speak($words.$lang.recording)
        $speaker.SetOutputToNull()
    }
} finally {
    $speaker.Dispose()
}

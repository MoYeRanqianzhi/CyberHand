# Only the product's offline meter consumes these guides. Do not send
# them to the mix or place a spoken track in a public example archive.
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech
$out = Join-Path $PSScriptRoot "../.cache/hands/voice"
$cue = Get-Content -LiteralPath (Join-Path $out "cue.json") -Encoding UTF8 -Raw | ConvertFrom-Json
$speaker = [System.Speech.Synthesis.SpeechSynthesizer]::new()
try {
    foreach ($lang in "zh", "en") {
        $speaker.SelectVoice($(if ($lang -eq "en") { "Microsoft Zira Desktop" } else { "Microsoft Huihui Desktop" }))
        $speaker.Rate = -1
        $speaker.SetOutputToWaveFile((Join-Path $out "$lang.wav"))
        $speaker.Speak($cue.words.$lang)
        $speaker.SetOutputToNull()
    }
} finally {
    $speaker.Dispose()
}

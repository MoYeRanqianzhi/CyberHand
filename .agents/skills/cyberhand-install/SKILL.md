---
name: cyberhand-install
description: Install or update CyberHand CLI, Harness or their agent skills. Fix missing ch and chh aliases or set a Windows shortcut icon.
license: MIT
---

# Install CyberHand

For updates, keep the existing method and components. For guides alone, skip to [Skills](#skills). For a new install, download and inspect the matching script.

- Windows x64 (SSE3, CX16, LAHF/SAHF) — [install.ps1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.ps1) with the commands below installs to `%USERPROFILE%\.local\bin`.
- macOS 14 or later (Apple Silicon or Intel) and Linux x64 glibc — [install.sh](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.sh) installs to `~/.local/bin`.

| Install | PowerShell | Linux or macOS | npm / Cargo | Commands |
| --- | --- | --- | --- | --- |
| CLI | `.\install.ps1 cli -Dir "$HOME\.local\bin"` | `sh install.sh cli` | `cyberhand-cli` | `cyberhand`, `ch` |
| Harness | `.\install.ps1 harness -Dir "$HOME\.local\bin"` | `sh install.sh harness` | `cyberhand-harness` | `cyberhand-harness`, `chh` |
| Both (default) | `.\install.ps1 both -Dir "$HOME\.local\bin"` | `sh install.sh both` | `cyberhand` | All four |

Scripts install the latest release, verify SHA-256, select a matching native build and leave PATH unchanged. macOS uses one build per architecture. Omit `--cpu` on Mac. On Windows and Linux the installer chooses the highest supported x86-64 level. Use `-Dir DIR` or `--dir DIR` for a custom directory. Use `-Force` or `--force` only for a known CyberHand upgrade. Check PATH for conflicts and verify matching `--version` output for each program and alias.

## Downloads

Links point to the latest release. For another [published tag](https://github.com/MoYeRanqianzhi/CyberHand/releases), replace `latest/download` with `download/TAG` in the URLs and pass `-Version TAG` or `--version TAG` to the script. On Windows or Linux, pin a lower level with `-Cpu v1` or `--cpu v1` if needed.

Mac builds arrive independently after the main release. Check the [release page](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest) for the requested architecture before installing. If it is pending, keep the existing installation or select an available version explicitly. Never mix tags or architectures. No CPU detector is required.

| macOS 14+ | Apple Silicon | Intel |
| --- | --- | --- |
| CLI | [arm64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-macos-arm64) | [x64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-macos-x64) |
| Harness | [arm64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-macos-arm64) | [x64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-macos-x64) |
| Checksums | [SHA256SUMS-macos-arm64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS-macos-arm64) | [SHA256SUMS-macos-x64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS-macos-x64) |

For Windows or Linux select the supported level.

| Binary | Baseline | SSE4.2+ | AVX2+ | AVX-512+ |
| --- | --- | --- | --- | --- |
| Windows CLI | [v1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-windows-x64.exe) | [v2](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-windows-x64-v2.exe) | [v3](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-windows-x64-v3.exe) | [v4](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-windows-x64-v4.exe) |
| Windows Harness | [v1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-windows-x64.exe) | [v2](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-windows-x64-v2.exe) | [v3](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-windows-x64-v3.exe) | [v4](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-windows-x64-v4.exe) |
| Linux CLI | [v1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-linux-x64) | [v2](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-linux-x64-v2) | [v3](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-linux-x64-v3) | [v4](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-linux-x64-v4) |
| Linux Harness | [v1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-linux-x64) | [v2](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-linux-x64-v2) | [v3](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-linux-x64-v3) | [v4](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-linux-x64-v4) |

Offline, put the selected binaries and their checksum manifest in one directory. Use the architecture-specific manifest above on Mac, or [SHA256SUMS](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS) for Windows, Linux and older releases that list Mac binaries there. For CPU tier detection include the [Windows](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-cpu-windows-x64.exe) or [Linux](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-cpu-linux-x64) detector. Supply that release's tag and `-From DIR` or `--from DIR`. Windows and Linux use v1 without a detector. For manual installs, verify hashes before running anything, use the reported CPU level where applicable, restore the command names (keep `.exe` on Windows), set execute permission on Linux or macOS and create aliases as for Cargo. [Licenses](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/LICENSE.txt)

### Windows shortcut icon

For a custom shortcut, download [CyberHand.ico](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/CyberHand.ico) and [SHA256SUMS](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS) from the same release. All CPU levels share one icon. Compare the hash from `Get-FileHash .\CyberHand.ico -Algorithm SHA256` with the `CyberHand.ico` entry. If the release lacks the icon or the checksum is missing or differs, leave the shortcut unchanged.

Keep the verified file at a stable path such as `%LOCALAPPDATA%\CyberHand\CyberHand.ico`. In the shortcut's **Properties → Shortcut → Change Icon**, select that file. The installer skips it and the Harness tray draws its own icon.

## Other sources

Replace `PACKAGE` with one name from the table. Use `cyberhand` for both programs. Version `0.0.0-alpha.0` contains only documentation.

- npm — `npm i -g --include=optional --allow-scripts=PACKAGE PACKAGE` selects the native build for the running Node.js architecture. On Mac the entry package fetches the matching checksum from GitHub with curl. For an earlier release use `PACKAGE@VERSION` without the leading `v`.
- For a script-free npm install on Apple Silicon, run `npm i -g --ignore-scripts cyberhand-cli-darwin-arm64 cyberhand-harness-darwin-arm64`. On Intel, use `cyberhand-cli-darwin-x64` and `cyberhand-harness-darwin-x64`. Omit any unwanted component.
- Cargo — `cargo install --locked --version VERSION PACKAGE`, where `VERSION` is the [latest release](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest) without the leading `v`. Cargo skips pre-releases unless `--version` names one. For static linking set `$env:RUSTFLAGS = '-C target-feature=+crt-static'` on Windows or prefix the Linux command with `CXXSTDLIB_x86_64_unknown_linux_gnu='' RUSTFLAGS='-C link-arg=-l:libstdc++.a'`.
- On macOS, use Xcode Command Line Tools, CMake and Perl, plus NASM for Intel. Set `export MACOSX_DEPLOYMENT_TARGET=14.0` before installing from Cargo. Use Option+X to open Harness and grant desktop permissions only when needed.
- From source, run `cargo install --locked --path crates/bundle --target-dir target` for both. Use `--path .` for CLI or `--path crates/harness` for Harness alone.

After Cargo, run `cyberhand install-aliases` or `cyberhand-harness install-aliases` for Harness alone. Scripts and npm already create aliases.

## Skills

Run `ch skill install cli`, `chh skill install harness` or `ch skill install both`. Either program installs guides offline into `~/.agents/skills`. An upgrade leaves installed guides in place. If a guide differs from the bundled copy, export it with `--dir DIR` into a fresh directory and compare both versions. Back up and preserve local edits. Check the active catalog with `ch models` before relying on model names in an older guide.

Without CyberHand, keep only the requested guide names.

```sh
npx skills add https://github.com/MoYeRanqianzhi/CyberHand/tree/main/.agents/skills --skill cyberhand-cli cyberhand-harness -g -a universal
```

<details>
<summary>MIT License</summary>

Copyright (c) 2026 CyberHand contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

</details>

---
name: cyberhand-install
description: Install or update CyberHand CLI, Harness or their agent skills. Fix missing ch and chh aliases.
license: MIT
---

# Install CyberHand

For a new install, download and inspect the script for your platform. For updates, keep the installed components and installation method. For guides alone, skip to [Skills](#skills).

| Platform | Installer | Default directory | CLI | Harness |
| --- | --- | --- | --- | --- |
| Windows x64 | [install.ps1](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.ps1) | `%LOCALAPPDATA%\CyberHand\bin` | [CLI](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-windows-x64.exe) | [Harness](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-windows-x64.exe) |
| Linux x86-64 glibc | [install.sh](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.sh) | `~/.local/bin` | [CLI](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-linux-x64) | [Harness](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/cyberhand-harness-linux-x64) |

| Install | PowerShell | Linux | npm / Cargo package | Commands |
| --- | --- | --- | --- | --- |
| CLI | `.\install.ps1 cli` | `sh install.sh cli` | `cyberhand-cli` | `cyberhand`, `ch` |
| Harness | `.\install.ps1 harness` | `sh install.sh harness` | `cyberhand-harness` | `cyberhand-harness`, `chh` |
| Both | `.\install.ps1 both` | `sh install.sh both` | Both packages | All four |

The scripts default to both components, verify SHA-256 and leave PATH unchanged. Set the directory with `-Dir DIR` or `--dir DIR`. Use `-Force` or `--force` only to replace a known CyberHand installation. Verify matching `--version` output for each program and alias on PATH.

## Downloads

For a [published tag](https://github.com/MoYeRanqianzhi/CyberHand/releases) including `v`, append `-Version TAG` or `--version TAG`. Replace `latest/download` in the links with `download/TAG` for that version.

Offline, put the selected binaries and [SHA256SUMS](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS) from the same release together. Supply the tag and `-From DIR` or `--from DIR`. For manual installs, verify hashes, remove `-windows-x64` or `-linux-x64` from filenames, set execute permission on Linux and create aliases as for Cargo. [Licenses](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/LICENSE.txt)

## Other sources

Replace `PACKAGE` with each selected package. `cyberhand` is reserved and `0.0.0-alpha.0` contains only documentation.

- npm — `npm i -g --allow-scripts=PACKAGE PACKAGE`
- Cargo — `cargo install --locked PACKAGE`. For static linking set `$env:RUSTFLAGS = '-C target-feature=+crt-static'` on Windows or prefix the Linux command with `CXXSTDLIB_x86_64_unknown_linux_gnu='' RUSTFLAGS='-C link-arg=-l:libstdc++.a'`.
- Before the first release, build from [source](https://github.com/MoYeRanqianzhi/CyberHand/archive/28b2b13969247bcc201f97e13a49dd1cc8524412.zip) with `cargo install --locked --path . --target-dir target` for CLI or `cargo install --locked --path crates/harness --target-dir target` for Harness.

After Cargo, run `cyberhand install-aliases` or `cyberhand-harness install-aliases` for Harness alone. Scripts and npm already create aliases.

## Skills

Run `ch skill install cli`, `chh skill install harness` or `ch skill install both`. Either program installs guides offline into `~/.agents/skills`. Use `--dir DIR` to change the parent. Preserve local edits.

Without CyberHand, keep only the requested guide names.

```sh
npx skills add https://github.com/MoYeRanqianzhi/CyberHand/tree/28b2b13969247bcc201f97e13a49dd1cc8524412/.agents/skills --skill cyberhand-cli cyberhand-harness -g -a universal
```

<details>
<summary>MIT License</summary>

Copyright (c) 2026 CyberHand contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

</details>

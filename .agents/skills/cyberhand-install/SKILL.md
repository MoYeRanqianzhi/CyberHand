---
name: cyberhand-install
description: Install or update CyberHand CLI, Harness or their agent skills. Fix missing ch and chh aliases.
license: MIT
---

# Install CyberHand

Download [install.ps1 for Windows x64](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.ps1) or [install.sh for Linux x86-64 glibc](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.sh). Inspect the script and run one command. For guides alone, skip to [Skills](#skills).

| Install | PowerShell | Linux | npm / Cargo package | Commands |
| --- | --- | --- | --- | --- |
| CLI | `.\install.ps1 cli` | `sh install.sh cli` | `cyberhand-cli` | `cyberhand`, `ch` |
| Harness | `.\install.ps1 harness` | `sh install.sh harness` | `cyberhand-harness` | `cyberhand-harness`, `chh` |
| Both | `.\install.ps1 both` | `sh install.sh both` | Both packages | All four |

The scripts verify SHA-256 and install into `%LOCALAPPDATA%\CyberHand\bin` or `~/.local/bin`. Check PATH and preserve unrelated commands. Verify matching `--version` output for each program and alias.

## Downloads

For a [published tag](https://github.com/MoYeRanqianzhi/CyberHand/releases) including `v`, append `-Version TAG` or `--version TAG`. Each asset is at `https://github.com/MoYeRanqianzhi/CyberHand/releases/download/TAG/FILENAME`.

Offline, put the selected files and [SHA256SUMS](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/SHA256SUMS) from the same release together. Supply the tag and `-From DIR` or `--from DIR`. Set the destination with `-Dir` or `--dir`.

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

# Release installers

Choose `cli`, `harness` or `both` explicitly. Obtain the installer from a trusted checkout or the selected [CyberHand release](https://github.com/MoYeRanqianzhi/CyberHand/releases). For downloads, use `https://github.com/MoYeRanqianzhi/CyberHand/releases/download/TAG/FILE` with the actual tag and filename. Save the script to a fresh directory and inspect it before running it.

| Platform | CLI only | Harness only | Both | Default bin directory |
| --- | --- | --- | --- | --- |
| Windows x64, PowerShell | `.\install.ps1 cli` | `.\install.ps1 harness` | `.\install.ps1 both` | `$env:LOCALAPPDATA\CyberHand\bin` |
| Linux x86-64, glibc | `sh install.sh cli` | `sh install.sh harness` | `sh install.sh both` | `~/.local/bin` |

Linux needs GNU tar and `sha256sum`, plus `curl` for online installs. The scripts default to the latest stable release. Pin the selection with `-Version` or `--version` when a tag is known. A custom `-Dir` or `--dir` names the bin directory itself. Neither script changes PATH.

## Offline installation

Use the same release's `SHA256SUMS` and the selected archives. CLI archives start with `cyberhand-` and Harness archives with `cyberhand-harness-`, followed by the tag and platform suffix. The tag is required even when there is only one version in the folder.

Set the variables to the local asset folder, actual tag (including `v`) and desired bin directory. These examples install only the CLI.

```powershell
.\install.ps1 cli -From "$assets" -Version "$tag" -Dir "$bin"
```

```sh
sh install.sh cli --from "$assets" --version "$tag" --dir "$bin"
```

Use `-x86_64-pc-windows-msvc.zip` for Windows and `-x86_64-unknown-linux-gnu.tar.gz` for Linux. The installer checks the SHA-256 digest and the extracted program's version before installing. On mismatch, stop and check the source, tag and files. Never skip verification.

## Upgrades and conflicts

For an authorized replacement of an existing direct install, add `-Force` on Windows or `--force` on Linux. A conflicting short command still blocks installation. Choose a separate directory and invoke the program by full path if changing PATH would shadow another tool.

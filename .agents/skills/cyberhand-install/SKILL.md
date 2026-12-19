---
name: cyberhand-install
description: Install or upgrade CyberHand CLI, Harness or their agent skills. Diagnose missing CyberHand commands, PATH issues and ch or chh alias conflicts.
license: MIT
---

# Install CyberHand

Match the requested component and scope. For skills alone, skip the program setup and go straight to [Agent skills](#agent-skills).

| Selection | Purpose | Cargo and npm package | Command | Alias |
| --- | --- | --- | --- | --- |
| `cli` | Terminal and agent tools | `cyberhand-cli` | `cyberhand` | `ch` |
| `harness` | Floating desktop app | `cyberhand-harness` | `cyberhand-harness` | `chh` |

Use `both` for the full installation. The package name `cyberhand` is reserved. Version `0.0.0-alpha.0` contains documentation only.

## Programs

1. Check the OS, CPU and, on Linux, libc. Prebuilt programs support Windows x64 and Linux x86-64 with glibc. Linux desktop operations need X11. Check for a supported target before proposing a source build on another platform.
2. Resolve each requested name with `Get-Command -All` in PowerShell or `type -a` in Bash. Check its target before running it. Repair a missing alias or PATH entry without reinstalling a working program. Preserve unrelated commands, including shell aliases.
3. Honor the requested method, version and destination. Keep offline installs offline. Upgrade through the original installer or package manager. For a fresh install, prefer a matching stable [GitHub release](https://github.com/MoYeRanqianzhi/CyberHand/releases). Verify the assets or executable package metadata first.

If no executable release exists, use verified local assets or a trusted checkout when the user allows a development build. The [pre-release source snapshot](https://github.com/MoYeRanqianzhi/CyberHand/tree/28b2b13969247bcc201f97e13a49dd1cc8524412) includes both programs, aliases and bundled guides. Report the revision for source builds. A workspace version alone does not establish that a release exists.

| Method | Instructions |
| --- | --- |
| Release download or offline archives | [Windows and Linux installers](references/installers.md) |
| npm, Cargo or a source checkout | [Package and build commands](references/packages.md) |

For Cargo or manually extracted programs, run `cyberhand install-aliases` from the intended installation, or `cyberhand-harness install-aliases` for Harness alone. It detects both programs in that directory. The release scripts and npm already create aliases. Keep one native executable per component. Linux uses links and Windows uses small forwarding files.

## Agent skills

Install the requested guides separately from the programs. Either program can write both bundled guides offline. Run one command using a verified executable, substituting its full name or path if needed.

| Requested guides | Command |
| --- | --- |
| CLI | `ch skill install cli` |
| Harness | `chh skill install harness` |
| Both | `ch skill install both` |

The default parent is `~/.agents/skills`. Append `--dir ./my-skills` for a custom parent. Check existing guides before writing and preserve local edits. The bundled `both` selection covers the two usage guides only.

Without a program, use the following command from a trusted CyberHand checkout. Keep only the requested names after `--skill`. To install this setup guide itself, select `cyberhand-install` from a revision that contains it.

```sh
npx skills add ./.agents/skills --skill cyberhand-cli cyberhand-harness -g -a universal
```

For a remote source, replace `./.agents/skills` with `https://github.com/MoYeRanqianzhi/CyberHand/tree/REVISION/.agents/skills`, substituting a verified tag or full commit ID. For a project-only install, run from the target project with `-p` in place of `-g` and supply a separate source. For an offline copy, preserve the entire selected skill directory, including its references and license.

## Verify

- Resolve the selected names again in the user's shell. Run `--version` through each long and short name. Both must report the same intended program and version. Pipe native Harness output to `Out-Host` in PowerShell to wait for the GUI executable. Avoid launching the app or capturing the desktop for a version check.
- If only absolute paths work, check for a missing PATH entry or a shadowing command. To test a bin directory in the current shell, use `$env:PATH = "$bin;$env:PATH"` or `export PATH="$bin:$PATH"`. Report any remaining setup for a new shell.
- Check each requested skill's `SKILL.md`, `agents/openai.yaml` and linked references under the actual destination. Report the installed paths, versions and any unresolved collisions or skipped checks.

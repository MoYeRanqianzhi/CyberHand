---
name: cyberhand-cli
description: Use the CyberHand CLI to inspect or operate a desktop, delegate a screen task with cyberhand exec, run the built-in agent from a terminal, or configure CyberHand models, sessions and desktop controls. Choose this skill for command-line integrations. The floating editor and tray belong to CyberHand Harness.
license: MIT
---

# CyberHand CLI

Choose the narrowest command that serves the request. Run `cyberhand --version` and the relevant subcommand's `--help` if the installed interface is uncertain. A configuration question alone needs no desktop capture or model request.

| Goal | Start here | Read when needed |
| --- | --- | --- |
| Inspect the desktop or choose each action yourself | `cyberhand use list-displays` or `cyberhand use --input accessibility list-windows` | [Target a screen, window or control](references/desktop.md) |
| Send many actions from another program | `cyberhand use daemon status` | [Resident service and streaming receipts](references/resident.md) |
| Delegate a bounded desktop task to an execution model | `cyberhand exec --vision single "Read the current document title"` | [Observation modes and handoff](references/exec.md) |
| Give the main model a task, files or a spoken request | `cyberhand agent --no-shell "Compare @before.png and @after.png"` | [Attachments, tools and results](references/agent.md) |
| Inspect models offline or change settings | `cyberhand models` | [Profiles, credentials and shared settings](references/configuration.md) |

## Follow the right task

- `use` needs no model. `exec` sends observations to the selected service. `agent` can use tools with the user's privileges. Keep captures, delegation and side effects within the user's request.
- Read the JSON receipt even on a successful exit. For a desktop task, pass its `session` to the next `use` or `exec` with `--session`. Repeat any display or window selection. For `agent`, its `session` resumes the main conversation and its optional `desktop_session` targets the computer.
- Without a selector, `CYBERHAND_SESSION` can supply a UUID. Otherwise each task starts fresh. `--continue` follows the recognized caller and falls back to the current directory only when the caller is unidentified.
- Check `reason` first. On `user_stop`, discard queued actions, report any `cleanup_errors` and wait for explicit permission to resume. This includes follow-up screenshots.
- Distinguish a dispatched action from a verified result. After an ambiguous failure, inspect the application before repeating anything that could have taken effect.

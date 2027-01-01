---
name: cyberhand-cli
description: Use the CyberHand CLI for browser automation, Playwright scripts and tests, MCP, desktop actions and annotations, or to run and configure agents from a terminal.
license: MIT
---

# CyberHand CLI

Use `cyberhand` or its installed alias `ch`. Read only the guide for the current operation.

| Goal | Example | Guide |
| --- | --- | --- |
| Choose each action yourself | `cyberhand use screenshot` | [Screens, input and accessibility](references/desktop.md) |
| Inspect a site, share a tab or reuse a profile | `cyberhand browser -s work open` | [Browser sessions and extensions](references/browser.md) |
| Capture a page or record a script | `cyberhand codegen --help` | [One-shot tools and recording](references/browser.md#capture-or-record) |
| Expose browser tools to an MCP client | `cyberhand mcp --browser` | [Browser MCP](references/browser.md#browser-mcp) |
| Script a page or combine desktop and browser actions | `cyberhand run --file inspect.js` | [Writing JS and TS scripts](references/run.md) |
| Run, generate or debug tests | `cyberhand test --list` | [Tests and test MCP](references/testing.md) |
| Inspect a saved browser trace | `cyberhand trace open trace.zip` | [Trace diagnostics](references/testing.md#trace-diagnostics) |
| Point something out or pin an image | `cyberhand use annotate --help` | [Screen annotations](references/desktop.md#screen-annotations) |
| Receive an image in your current agent turn | Start `cyberhand mcp` from a trusted MCP client | [Image delivery](references/desktop.md#receive-an-image-in-the-current-turn) |
| Keep a connection open | `cyberhand use daemon start`, then `cyberhand use connect` | [Resident service](references/resident.md) |
| Delegate a screen task | `cyberhand exec "Find the delivery date"` | [Observation and handoff](references/exec.md) |
| Run the main agent | `cyberhand agent "Compare @a.png and @b.png"` | [Messages, tools and results](references/agent.md) |
| List profiles offline | `cyberhand models` | [Configuration](references/configuration.md) |

Direct desktop and browser scripts need no model. In `run`, [`tools.computer_exec`](references/run.md#delegate-a-desktop-step) can send one step and its observations to the configured execution model. Browser controllers and named sessions are separate from desktop UUIDs. `workflow()` and scripted subagents belong to the interactive Harness `run` tool. Standalone `exec` uses the execution model and `agent` uses the main model. Both commands accept `--model provider/id`, `--effort LEVEL` and `--speed TIER`. Only select a tier listed by `ch models` for that deployment.

Read the JSON receipt before choosing the next action. Reuse `session` with `--session UUID` across `use`, `run` and `exec`. For `agent`, `session` identifies the conversation and `desktop_session` identifies its desktop task. `--continue` resumes by caller session, or by directory for unidentified callers. Without either flag, `CYBERHAND_SESSION` supplies the ID if set. Otherwise a new task starts.

On `reason=user_stop`, stop the sequence including screenshots. Wait for the user to resume.

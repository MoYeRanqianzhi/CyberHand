---
name: cyberhand-cli
description: Use CyberHand from a terminal or another agent to operate browsers, control or annotate a desktop, automate tasks with JavaScript, delegate screen tasks, run the built-in agent, resume sessions or configure CLI models and tools.
license: MIT
---

# CyberHand CLI

Read the guide for the requested operation.

| Goal | Example | Guide |
| --- | --- | --- |
| Choose each action yourself | `cyberhand use screenshot` | [Screens, input and accessibility](references/desktop.md) |
| Control a website or a shared tab | `cyberhand browser -s work open` | [Browsers and session isolation](references/desktop.md#browser-automation) |
| Plan, run or debug browser tests | `cyberhand test --list` | [Tests and agent tools](references/desktop.md#tests-and-agent-tools) |
| Inspect a saved browser trace | `cyberhand trace open trace.zip` | [Trace diagnostics](references/desktop.md#trace-diagnostics) |
| Branch on desktop observations in one process | `cyberhand run --file inspect.js` | [JavaScript automation](references/desktop.md#javascript-automation) |
| Point something out or pin an image | `cyberhand use annotate --help` | [Screen annotations](references/desktop.md#screen-annotations) |
| Receive an image in your current agent turn | Start `cyberhand mcp` from a trusted MCP client | [Image delivery](references/desktop.md#receive-an-image-in-the-current-turn) |
| Keep a connection open | `cyberhand use daemon start`, then `cyberhand use connect` | [Resident service](references/resident.md) |
| Delegate a screen task | `cyberhand exec "Find the delivery date"` | [Observation and handoff](references/exec.md) |
| Run the main agent | `cyberhand agent "Compare @a.png and @b.png"` | [Messages, tools and results](references/agent.md) |
| List profiles offline | `cyberhand models` | [Configuration](references/configuration.md) |

`use`, `browser` and `run` need no model. `exec` sends desktop observations to the execution model. `agent` uses the main model. Both model commands accept `--model provider/id` and `--effort LEVEL`.

Read the JSON result. Reuse `session` with `--session UUID` across `use`, `run` and `exec`. For `agent`, `session` identifies the conversation and `desktop_session` identifies its desktop task. `--continue` resumes by caller session, or by directory for unidentified callers. Without either flag, `CYBERHAND_SESSION` supplies the ID if set. Otherwise a new task starts.

On `reason=user_stop`, stop the sequence including screenshots. Wait for the user to resume.

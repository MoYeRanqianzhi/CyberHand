---
name: cyberhand-harness
description: Operate CyberHand Harness, the floating desktop app. Query or reload a running instance, change models and shortcuts, manage tasks and pinned sessions, attach files, dictate or use voice wake.
license: MIT
---

# CyberHand Harness

Use `cyberhand-harness status` to inspect the running instance and `cyberhand-harness reload` after editing settings. Both return JSON without opening a window. If the app is stopped, launch `cyberhand-harness` or start hidden with `cyberhand-harness --background`. Press Alt+X to open the editor. Drag its left pointer to move it.

Inside Harness, use `read` on the listed guide and resolve links under `builtin://cyberhand-harness/`, for example `builtin://cyberhand-harness/references/editor.md`. A configured local guide uses its own directory.

Choose a main model with `/model`. Type a request, attach files if needed and press Enter. The editor hides while the task runs. Reopen it to steer the task or check `/status`. The same conversation stays pinned across launches.

| Goal | Read |
| --- | --- |
| Control a running instance, send, steer, stop, resume, attach files or answer questions | [Command line and editor](references/editor.md) |
| Set defaults, pin a conversation or change shortcuts and appearance | [Settings](references/settings.md) |
| Send speech, dictate text, choose a microphone or enable speech services | [Voice](references/voice.md) |

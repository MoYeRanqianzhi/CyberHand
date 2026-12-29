---
name: cyberhand-harness
description: Operate CyberHand Harness, the floating desktop app. Query or reload a running instance, change models and shortcuts, manage screen annotations, tasks and pinned sessions, orchestrate subagents with run and dynamic workflows, attach files, dictate or use voice wake.
license: MIT
---

# CyberHand Harness

Use `cyberhand-harness status` to inspect the running instance and `cyberhand-harness reload` after editing settings. Both return JSON without opening a window. If the app is stopped, launch `cyberhand-harness` or start hidden with `cyberhand-harness --background`. Use the tray or launch again to open the editor. On Windows, macOS and X11 you can also press Alt+X and drag the left pointer to move the editor. On Wayland the compositor places the window.

On macOS 14 or later, Harness requires Screen Recording access at startup, including `--background` and standalone model settings. If startup fails, allow the app named by macOS in System Settings → Privacy & Security → Screen & System Audio Recording. A terminal launch may list the terminal instead. Reopen the authorized app and start Harness again. Microphone access is separate. Alt means Option. Press Option+X or use the menu bar icon to open the editor. Use Command+V for paste and Command+Z for undo.

Use the same `CYBERHAND_HOME` for startup and control commands. Only one instance owns a desktop. To change homes, exit the running instance first.

On Wayland, Harness requests screen and input access once at startup, even in the background. Select the intended monitor if prompted. Check `/status` for access. After cancellation or revocation, text chat still works. Use `/quit` and relaunch to request access again.

Inside Harness, use `read` on the listed guide and resolve links under `builtin://cyberhand-harness/`, for example `builtin://cyberhand-harness/references/editor.md`. A configured local guide uses its own directory.

The catalog starts empty. Open [model settings](references/settings.md#providers-and-models) with `cyberhand-harness providers` or `/providers` to add a provider and model. Choose a main model with `/model`. Type a request, attach files if needed and press Enter. The editor hides by default. Use `/settings` to keep it open for follow-ups or start a new recording after a spoken turn. Reopen the editor to steer the task or check `/status`. The same conversation stays pinned across launches.

| Goal | Read |
| --- | --- |
| Control a running instance, send, steer, stop, resume, attach files, answer questions or review model messages | [Command line and editor](references/editor.md) |
| Call tools programmatically, filter results or schedule subagents | [Scripts and dynamic workflows](references/editor.md#scripts-and-dynamic-workflows) |
| Identify or stop the right browser | [Browser controllers](references/editor.md#browser-controllers) |
| Draw, move, copy or recover screen annotations | [Screen annotations](references/editor.md#screen-annotations) |
| Set defaults, pin a conversation or change shortcuts and appearance | [Settings](references/settings.md) |
| Start a full-duplex call, send speech, dictate text, choose a microphone, manage a user voice sample or enable speech services | [Voice](references/voice.md) |

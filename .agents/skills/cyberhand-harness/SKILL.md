---
name: cyberhand-harness
description: Use or configure CyberHand Harness, the floating desktop app. Covers tray actions, slash commands, pinned conversations, attachments, shortcuts, microphones, dictation, spoken replies and voice wake.
license: MIT
---

# CyberHand Harness

Start `cyberhand-harness` or launch hidden with `cyberhand-harness --background`. Use the tray or launch again to open the editor. Windows and X11 also support Alt+X. On Wayland the compositor places the window.

On Wayland, Harness requests screen and input access once at startup, even in the background. Select the intended monitor if prompted. Check `/status` for access. After cancellation or revocation, text chat still works. Use `/quit` and relaunch to request access again.

Choose a main model with `/model`. Type a request, attach files if needed and press Enter. The editor hides while the task runs. Reopen it to steer the task or check `/status`. The same conversation stays pinned across launches.

| Goal | Read |
| --- | --- |
| Send, steer, stop, resume, attach files or answer questions | [Editor and slash commands](references/editor.md) |
| Set defaults, pin a conversation or change shortcuts and appearance | [Settings](references/settings.md) |
| Send speech, dictate text, choose a microphone or enable speech services | [Voice](references/voice.md) |

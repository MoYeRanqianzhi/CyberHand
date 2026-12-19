---
name: cyberhand-harness
description: Use, configure or troubleshoot CyberHand Harness, the floating desktop app. Choose this skill for the tray, slash commands, pinned conversations, attachment cards, wake shortcuts, glass cursor, microphone, dictation, spoken replies or voice wake. Terminal automation belongs to the CyberHand CLI.
license: MIT
---

# CyberHand Harness

Start `cyberhand-harness` to open the editor or `cyberhand-harness --background` to start hidden. Press Alt+X, activate the tray icon or launch the app again to bring it back. Shortcuts can be customized. Waking while native voice mode is ready starts recording.

Use slash commands in the **empty editor**. Use `/status` to check the task, model and pinned conversation. Use `/help` for available commands and `/show` for a local demonstration of the result window. A setup question needs no sample submission, recording or live service call.

| Request | Read only the relevant guide |
| --- | --- |
| Send, steer, stop, resume, switch conversations, attach files or answer a question | [Editor and task lifecycle](references/editor.md) |
| Set the main model, save a shortcut, pin a session, change the cursor or diagnose startup | [Shared settings and app.json](references/settings.md) |
| Choose a microphone, send raw speech, insert a transcript, enable spoken output or configure listening | [Voice and service contracts](references/voice.md) |

Keep the user's draft, active work and saved pin intact unless the request calls for changing them. Hiding keeps the task running. Quitting discards the in-memory draft. Wait for a stopping task to finish before changing its session or model.

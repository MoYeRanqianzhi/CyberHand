# Work in the floating editor

## Open and inspect

The floating editor follows the pointer's monitor and starts near the bottom of its work area. Drag the glass pointer at the left to move it. Click the tray icon or use the configured wake shortcut. Linux uses StatusNotifierItem when a tray host is present. All tray functions are also available from the editor.

Type `/` in a blank draft. Use the arrow keys to select, Tab to complete or Enter to confirm. A line starting with `//`, text containing an attachment and an answer to a question are handled as ordinary input. Avoid inserting a command into an existing draft. A single Esc dismisses the current menu, cancels voice input or hides the editor according to context.

## Keep the conversation straight

| Intent | Action |
| --- | --- |
| Check the active request, profile and first eight characters of the pin | `/status` |
| Start a new conversation and pin it | `/new` |
| Switch to an existing conversation and keep using it | `/resume` or `/pin`. Choose from the most recent 64 or append the full main-session UUID |
| Select a model or reasoning effort for this process | `/model`, `/model provider/model`, `/effort`, `/effort high` or `/effort default` |
| Read saved values and clear temporary overrides | `/reload` |
| Hide or exit | `/hide` or `/quit`. Confirm exit when there is a draft or active work |

The first accepted task writes a pin. Relaunches use that same conversation across directories. Changing the pin affects future launches too. For the complete ID, read only `pinned_session` in the active app settings. The draft and undo history survive hiding within one process. Restarting restores conversation history without restarting old background processes.

If a journal is missing or the pin changed on disk, inspect the stored ID and ask which history to use if unclear. Avoid creating a new journal as a repair. After an intentional edit, reload while idle and verify with `/status`. The CLI's `--continue` lookup is independent of the pin.

## Submit or interrupt

- **Idle.** Enter or the arrow submits the draft. Once accepted, the editor hides and gives focus back to the previous application.
- **Running with content.** Send to steer the current request. Wait to switch session, model or saved settings until the request has finished.
- **Running without content.** Click the square or use `/stop`. An empty Enter leaves the task running. The default emergency shortcut is two Esc presses with a release between them, at most 400 ms apart. It cancels the task group, including children, pending answers and audio.
- **Stopping.** The main model may take up to ten seconds to close out with tools disabled. Editing a draft is safe. Wait for the stopped state.
- **Stopped.** Resume only when the user wants to continue. Use the triangle or `/continue`. Hiding and moving the mouse do not stop work.

## Attach content

Paste with Ctrl+V, drop files or press Alt+Shift+X while files are selected in the foreground file manager. Selection capture works in Windows Explorer and on the desktop. On X11 the foreground application must offer local file URIs through PRIMARY. If unavailable, drag the files instead.

Each item occupies one character at the caret or replaces a selection. Hover over a shortened name for metadata and an image preview. Select a card, drag it onto another to reorder, remove it with its close control or use ordinary editing and undo. Check the inline order before sending. Duplicate paths are only attached once.

The editor accepts an attachment-only turn. A request can contain up to 64 parts and 32 MiB of decoded content. A preview proves local decoding only. If a file or model capability check fails, keep the draft and fix the offending item. Native voice input sends attachments while leaving the hidden text draft unsent.

## Answer and collect results

The model chooses `show` for a result or question and can use `speak` with speech output configured. Ask for a visible result explicitly when needed. A final `handoff` ends the run without automatically opening a result window.

Scroll long results and use Copy path for a delivered file. When a reply is requested, select one row or type a custom answer in the last row. Click Submit or press Enter. The microphone can also answer when available. Closing the question reports cancellation. Adjacent spoken and visual prompts can share one answer. A voice-only question can be answered in text using the wake shortcut.

# Editor and slash commands

Type `/` in an empty editor. Scroll over the editor or list, drag the scrollbar, or move one row at a time with the arrow keys. Click a command or use Tab to complete and Enter to confirm. Esc dismisses the menu, cancels recording or hides the editor. Begin with `//` to send ordinary text. All tray actions are available here.

| Command | Action |
| --- | --- |
| `/help`, `/status` | List commands or check the task, model and pin |
| `/model`, `/effort` | Choose for this process, or type `/model provider/id`, `/effort high` or `/effort default` |
| `/new` | Create and pin a conversation |
| `/resume`, `/pin` | Select and pin a recent conversation or append its full main-session UUID |
| `/settings`, `/mic` | Change preferences or choose an input device |
| `/reload` | Reload files and clear temporary overrides |
| `/show` | Try a local result and question |
| `/hide`, `/quit` | Hide with the draft intact or exit and discard it |

## Run a task

Enter or the arrow sends a draft. During a task, send more content to steer it. With no content, click the square or use `/stop`. On Windows and X11, two Esc taps within 400 ms stop the task group by default. On Wayland use `/stop` or end desktop sharing. Once stopped, click the triangle or use `/continue`. Switch models, conversations or reload when idle or stopped.

## Attach and answer

Paste with Ctrl+V. Wayland accepts UTF-8 text, PNG and local file URI lists. On Windows and X11 you can also drop files or press Alt+Shift+X to attach selected files from the foreground file manager. Each attachment occupies one character at the caret. Hover to preview, drag cards to reorder, remove with Delete or undo with Ctrl+Z. Attachments can be sent alone.

Ask for a visible result when needed. The agent uses `show` for text, images, tables, files or questions and can use `speak` for audio. Scroll results or select Copy path for a file. Select an option or type in the last row, then click Submit or press Enter. Voice replies are also available. Use the wake shortcut to answer a spoken question in writing.

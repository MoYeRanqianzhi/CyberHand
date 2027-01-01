# Command line and editor

## Control the running instance

Use `cyberhand-harness` or its installed alias `chh` under the same user, desktop and `CYBERHAND_HOME`. From the app's own shell tool, invoke `"$CYBERHAND_HARNESS_EXE" status` in Bash or sh, `& $env:CYBERHAND_HARNESS_EXE status | Out-Host` in PowerShell or `"%CYBERHAND_HARNESS_EXE%" status` in cmd. This works without an installed alias.

| Arguments | Effect |
| --- | --- |
| `status`, `reload` | Inspect effective settings or reload without focusing the editor. During work, `activity` gives a localized phase without session titles or tool arguments. Check `recording` for microphone capture and `live_audio` for sharing with the main model. During a call, sharing includes audio buffered for upload |
| `providers` | Open [model settings](settings.md#providers-and-models). Check `providers_visible` in a running instance. With no resident, this opens a standalone window |
| `focus`, `hide` | Focus the question, result or editor, or hide the editor |
| `shows [PAGE]` | Restore the open cards at the last selection or a one-based page, oldest first. Check `show_count`, `show_index` and `show_hidden` in `status` |
| `hide-shows`, `hide-all` | Temporarily hide the cards alone or all windows. Repeating a hide command keeps them hidden |
| `dismiss`, `dismiss-all` | Close the current notice or all notices. A pending question survives `dismiss-all`. If `dismiss` returns `reply_required`, inspect `question` and use `answer ID --cancel` only for an intentional skip |
| `messages`, `messages --before ID` | Read up to 64 card and speech summaries in reverse order. If `more` is true, use the last ID to read older messages |
| `messages ID` | Read text and card metadata with a full ID. Each `messages` command defaults to the pin. Add `--all-sessions` to include other local conversations without switching the pin |
| `messages --timeline`, `messages [ID] --open`, `messages ID --play` | Open the timeline, show a specific or the latest message, or play its recording. Check `timeline`, `message_id` and `replaying` in `status` |
| `messages ID --attach` | Insert a quote into the visible draft without sending. Check the `attachments` count. Include `--all-sessions` again for a foreign ID |
| `quit` | Exit an idle instance. It refuses to discard a draft, recording or unfinished task |
| `send "Request" --attach FILE` | Start with literal text, files or both. Repeat `--attach` for more files. Use `-` for UTF-8 stdin. Keep the editor draft intact |
| `attach [--focus] FILE...`, `send --draft` | Add files to the user's draft without sending. Use `--focus` to reveal it without starting a recording. Only `send --draft` submits the prepared text and files. When `editing_command` is true, leave the local command intact |
| `unsent` | Recover the oldest compatible local draft in the current conversation. Other recordings stay parked. Check `preparing_messages`, `unsent_drafts` (current conversation) and `total_unsent_drafts` in `status` |
| `send --steer REQUEST_ID "Update"` | Send a correction to the active `request_id`. Repeat freely, or use `--draft` to send the editor contents. This also works during a question and leaves its answer open. A correction sent before the answer reaches the model first, even when its file finishes loading later. An `unsupported_audio` draft stays in the editor once. A file still loading at IPC timeout or disconnect loses its queue position. The next inference reads the pending messages together, in send order. Check `queued_messages` in status |
| `send --live-screen "Request"` | Share the entire primary screen for one new task. Requires a Qwen Realtime deployment with `live_video` input. Use only when requested. The editor equivalent is `/live Request`. Check `live_screen` in status. Sharing pauses for questions and ends on stop or completion. A failed start leaves the local `/live` command editable for retry |
| `result REQUEST_ID` | Use the ID from send. While active the result is null. On completion check `result.status`, `message`, `files` and `sources`. The next accepted request, pin change or exit invalidates the ID |
| `question`, `answer ID "Reply"` | Inspect a pending question, then deliver the user's answer. Alternatives include `--choice 2` for the second row, `-` for stdin and `--cancel` |
| `model`, `effort`, `speed` | List profiles, reasoning levels or service tiers. Append a value to save it, optionally with `--temporary` to skip saving. Use `effort none` to disable reasoning when supported, or `effort default` to restore the model default |
| `mic [DEVICE_ID]` | List device IDs, select one or use `mic default` to follow the system |
| `user-voice record` | Open the [user voice recorder](voice.md#user-voice) without starting capture. Check `user_voice_recorder` and `recording` in `status` |
| `user-voice status`, `user-voice set FILE`, `user-voice on`, `user-voice off`, `user-voice clear` | Inspect, import and enable, enable, disable or remove the local sample. These work offline. Use `set -` for Base64 on stdin |
| `shortcut [NAME] [CHORD...]` | Read bindings or set a sequence. Use a field name from [settings](settings.md), for example `shortcut wake alt+x alt+x --interval-ms 400`. Use `off` to disable or `default` to reset |
| `glass-cursor on`, `glass-cursor off` | Switch the Harness coordinate cursor |
| `glass-annotations on`, `glass-annotations off` | Switch glass highlights on ink. Add `--temporary` for this run |
| `traffic-lights on`, `traffic-lights off` | Use tinted glass window controls at the top left or the original controls on the right |
| `uniform-text on`, `uniform-text off` | Use one text color for the system theme or restore local contrast |
| `frosted-glass on`, `frosted-glass off` | Soften background detail or restore clear glass |
| `annotate overview`, `annotate [--session UUID] [--display ID] OPERATION` | Inspect or edit the running app's [screen annotations](#screen-annotations) |
| `smooth-pointer on`, `smooth-pointer off` | Choose eased or instant pointer travel for new tasks. Use `--temporary` for this session |
| `keep-open-after-send on`, `keep-open-after-send off` | Keep the editor visible after sending or restore automatic hiding |
| `auto-record-next-turn on`, `auto-record-next-turn off` | Start a new recording after a spoken turn or cancel that behavior. Enable only at the user's request |
| `voice-wake on`, `voice-wake off` | Enable or disable an already configured wake service. Only enable at the user's explicit request. Monitoring continues with the window hidden |
| `sessions`, `new`, `resume UUID`, `pin UUID` | List the 64 most recent IDs plus the current pin, parked drafts and chats with unsent input, create and pin a conversation or switch to an existing one. Use `sessions --titles` for the optional `session_titles` map. Switching restores that conversation’s own editor. Find parked edits in `draft_sessions` and counts by conversation ID in `unsent_sessions`. Check `parked_drafts` in status |
| `rename "Quarterly budget"` | Rename the pinned conversation without sending a model message. The pin stays unchanged |
| `tasks`, `stop ID`, `stop`, `force-stop` | List work, cancel one task or stop the request. Force stop also cancels the closing report and pauses voice wake |
| `continue`, `retry` | Resume a stopped request |
| `context`, `usage`, `compact [focus]` | Inspect token usage or request a checkpoint. `outcome` distinguishes completed, interrupted and failed requests. Usage includes only reported counters |

Model, effort, speed, mic, shortcut, appearance, continuous input and voice wake changes save by default. Add `--temporary` to apply until reload or exit. Model, effort and speed selections work during a task. Compare `model`, `effort` and `speed` with `active_model`, `active_effort` and `active_speed`. Check `profile_pending` for changes awaiting a compatible inference or the next task. Compare `metrics.speed` with the optional provider receipt `metrics.reported_tier` in `chh usage` or `/usage`. The selected speed alone does not confirm the service tier. A busy instance accepts `reload` once and sets `reload_pending` until it can safely refresh. Check the exit code and JSON `status`. For `not_running`, decide whether to start the app. For `busy`, wait for the task or input to finish. Correct `invalid_config` and retry `reload`. Inspect `status` after `shortcut_conflict` or a lost receipt before repeating a change.

If a request fails, inspect its explicit result for a safe reason, recovery hint and optional HTTP status. Resolve credential or configuration issues before continuing. If `result.unconfirmed_attachments` is positive, reattach needed files explicitly. Continuing does not replay ordinary media or documents. Spoken instructions have their own journal records.

Only submit a parked draft or answer a user question when the person has explicitly asked you to do so. Use the ID returned by `question`. If it goes stale, discard the reply. A prompt starting with `/` is sent literally. Use explicit attachment flags for files, relative to your working directory.

After a paste, Enter waits for successful insertion. A failed paste never confirms a default answer. If `send --draft` returns `draft_pending`, let the clipboard, selection or snip finish and verify the draft before submitting.

Send, stop and compaction commands acknowledge receipt. Check `status` for completion. While `compacting` is true, `compaction_state` is `queued` or `running`. Look for `completed`, `unchanged`, `cancelled` or `failed` before relying on an updated summary. The journal may contain an older checkpoint even if a later attempt failed.

## Slash commands

In text mode, type `/` in the editor. Suggestions appear above it, even with a recording parked. Ctrl+/ protects an existing draft by opening a separate command line. In `/help`, use Tab to complete a command. Selecting `/rename` or `/live` also preserves the underlying draft while you fill in the argument. In voice mode, `/` opens that same line while recording continues. It stays below the suggestions as you filter them. Navigate with arrows or scroll, Tab to complete and Enter to confirm. While the first input is loading, Esc, the stop button or the tray cancels the pending submission and preserves the draft. Check `can_cancel_input` in `status` before cancelling an input with `stop`. Otherwise Esc dismisses the menu, cancels recording or hides the editor. Begin with `//` to send ordinary text.

| Command | Action |
| --- | --- |
| `/unsent` | Restore a correction that could not load or was interrupted during loading. If this chat has no unsent input, select a chat with unsent input and run `/unsent` there. While a question is open, recover text and files independently. Answer before recovering a voice take on the recording model. Recovery copies exist in memory only until exit |
| `/help`, `/status` | List commands or inspect live activity, queued changes and the pinned chat. After failure, `status` includes `last_failure` with a reason code, optional HTTP status and unconfirmed attachment count. It clears on a new accepted turn or chat change. Press Enter on the first status row to restore a pending question, including a hidden one |
| `/speed` | List supported tiers on this model. Use `/speed fast` to select a declared tier or `/speed default` to restore its default. Enter saves and S applies temporarily |
| `/model`, `/effort` | Choose with Enter to save or S for this process. The same keys work in the tray menu drawn by Harness. Also accepts `/model provider/id`, `/effort high`, `/effort none` or `/effort default` |
| `/new` | Create and pin a conversation |
| `/resume`, `/pin` | Select a conversation or append its full main-session UUID. A failed switch keeps the selection. Press Esc to return to the draft |
| `/rename New title` | Set a one-line title of up to 80 characters, even during a task |
| `/settings`, `/shortcuts`, `/mic` | Open [settings](settings.md), jump to **Keyboard shortcuts** or choose a microphone |
| `/voice`, `/text`, `/voice-once` | Switch input or speak just once |
| `/duplex`, `/duplex --live-screen` | Start a [full-duplex call](voice.md#full-duplex-calls) with continuous microphone upload. Only the second command shares the primary screen. Press Esc in the editor to end the call |
| `/pause`, `/resume-recording`, `/retake` | Control a recording |
| `/history`, `/attach`, `/send`, `/focus` | Recall an input, pick a file, send or focus the editor. Esc dismisses a loading, empty or failed history list without sending the draft |
| `/messages` | View the latest card or speech. Left and Right step through messages. Space plays or stops recorded speech. Esc opens the timeline |
| `/timeline` | Use Up and Down to select a message and Enter to view it. Tab switches between the pin and all local conversations |
| `/move` | Move with arrows, Shift for precision, Tab for another display, Home for default placement. Enter accepts and Esc restores the original position |
| `/quote`, `/selected` | Insert editable quoted text or attach files from the application active before wake. Text uses UI Automation, macOS Accessibility or X11 PRIMARY with an AT-SPI fallback. Neither action sends the draft or changes the clipboard |
| `/snip` | Freeze the display under the pointer and drag to attach a region as an in-memory PNG. For keyboard selection, move with arrows, mark each corner with Enter, switch displays with Tab or cancel with Esc. Shift moves 10 pixels and Ctrl moves 100 |
| `/context`, `/usage`, `/compact [focus]` | View live context, usage and cache hits or request compaction. Between turns, use `/stop` to cancel a running summary |
| `/reload` | Reload files and clear temporary overrides |
| `/show` | Try a local result and question |
| `/annotations` | Select a drawing and layer to delete individual marks. Undo, redo, stash or recover drawings |
| `/hide`, `/quit` | Hide with the draft intact or exit and discard it |
| `/shows`, `/hide-shows`, `/hide-all` | Restore open cards, hide the cards or hide every window |
| `/dismiss`, `/dismiss-all` | Close the current card or all notices |

## Run a task

On Windows, macOS and X11, Alt+X opens the editor and can submit a visible draft even after focus moves elsewhere. Alt+Z restores only the editor without starting a recording or sending. Enter or the arrow sends a draft. During a task, send more content to steer it.

Open cards stay together until dismissed, the pin changes or Harness exits. Click the square markers above a card or focus it with `/shows` and press Left or Right. Use Alt+Left or Alt+Right when editing an answer. Closed cards remain available through `/messages`.

Alt+H hides all windows and pauses manual recording. During a full-duplex call it ends the call. The minus button hides just the cards. Press Alt+H again to restore hidden cards, including notices that arrived while hidden. Alt+D closes the current card. On a question it warns first. Press it again within three seconds to skip. Editing or hiding the question clears the warning. Press Alt+Shift+D or click **Close all** to the right of the page markers to dismiss all notices and keep the pending question and reply.

With no content, click the square or use `/stop`. Use `/tasks` and `/stop UUID` for one task. On Windows, macOS and X11, two Esc taps within 400 ms stop the task group by default. On Wayland use `/stop` or end desktop sharing. Use `/force-stop` to also cancel the closing model request and pause voice wake. Windows, macOS and X11 bind this to Ctrl+Alt+X. Once stopped, click the triangle or use `/continue` or `/retry`. Switch conversations when idle or stopped. Returning to a conversation or restarting restores Continue if the last entry is a task stop or failure. Recovery always needs an explicit action.

## Browser controllers

Use the Review action in `/tasks` or `browser-show ID` to let the user inspect one browser in a private window. `browser-show ID --close` closes just that window. Check `tasks` for its `review` state. When `debug.manual` is true, wait for the user to release control before continuing the script.

When a script pauses, match both the browser `id` and `debug.pauseId` from `tasks`. Use `browser-resume ID PAUSE_ID` to continue or add `--step` to pause before the next operation. The editor's `/tasks` palette also offers resume, step and stop. A stopped conversation can still have live browsers.

Use `cyberhand-harness status` to see `browser_controller` and `cyberhand-harness tasks` to list `browsers`. Match controller, preset, session and browser UUID before using `stop UUID`. Stopping an attached browser disconnects it. For website actions inside Harness, use the listed `cyberhand-browser` skill. Each application, conversation, subagent and workflow has its own browser sessions.

## Scripts and dynamic workflows

Ask in the editor for the result and decision rule, for example "Check each invoice total and have a second worker review only discrepancies. Return file names and differences." The interactive main model can call `run`. There is no `/run` command. A subagent, a full-duplex call and `cyberhand agent` lack the scripting tool. The separate `cyberhand run` command has no subagents.

Inside Harness, read `cyberhand-run` for JavaScript, foreground tool calls and returned values. Read `cyberhand-workflows` for dynamic batches, steering and cancellation when delegation is enabled. Find each location in the current skills list. A configured skill with the same name overrides its bundled version.

With `agent.max_subagents` set to zero the model can still combine foreground tools in `run`. For an active script, inspect `/tasks` or `cyberhand-harness tasks`. Stop the script and its descendants with `/stop ID` or `cyberhand-harness stop ID`. A workflow handle lasts for one script. Check the target for partial effects before resuming.

## Attach and answer

For a Show preview, use a local PNG, JPEG, WebP, GIF or BMP up to 24 MiB, 8192 pixels per side and 20 megapixels. File checks and decoding run off the window thread. If the 60-second read times out, retry or present the text first. Use `files` to share a path without decoding the image.

Tab and Shift+Tab cycle and preview attachments when no menu is open. Use Alt+Left or Alt+Right to reorder the selection. Ctrl+C and Ctrl+X copy or cut plain text selections. Page Up and Page Down scroll a result. Press Ctrl+Shift+C repeatedly to copy successive file paths.

Use Up and Down in an empty editor to reuse text from this conversation. Type `@` to pick files or paste with Ctrl+V. Wayland accepts UTF-8 text, PNG and local file URI lists. On Windows, macOS and X11 you can also drop files or press Alt+Shift+X to attach selected files from the foreground file manager. Each attachment occupies one character at the caret. Hover to preview, drag cards to reorder, remove with Delete or undo with Ctrl+Z. Attachments can be sent alone.

Press Left in an empty editor to see the latest model message. Use the arrows above the card to browse. Click the vertical timeline icon between them or press Esc to open the timeline. Recorded speech also has a **Play** button beside **Quote**.

Click **Quote** above a past message or use the same `attach` shortcut while a card or timeline row has focus. A quote behaves like one file in the draft, including while recording. On submission a card contributes its text, table, choices and file names, plus one image part for any saved preview. Attach the actual files separately if needed. A speech quote contributes only its script.

On macOS, Option+Shift+X reads local file URLs exposed through Accessibility by Finder or another file view. When the view does not expose them, drag files or paste with Command+V. Use Option for Alt in global shortcuts.

On X11, direct file selection requires the active view to offer local file URIs through PRIMARY. For Thunar and PCManFM, use a file manager action with `cyberhand-harness attach --focus -- %F` or copy and paste explicitly. Pass each file as a separate argument.

Files are read for submission in draft order. If any file moved or became unreadable, the message stays unsent. Restore or replace the missing item before sending the draft again. Submitting a cloud placeholder can make the OS download it.

Ask for a visible result when needed. The agent uses `show` for text, images, tables, files or questions and can use `speak` for audio. Scroll results or select Copy path for a file. Select an option or type in the last row, then click Submit or press Enter. Voice replies are also available. Questions wait for active desktop operations to finish and hold subsequent desktop batches across child agents until answered or cancelled. Ordinary notifications do not pause actions. Use the wake shortcut to answer a spoken question in writing.

## Screen annotations

Open `/annotations` and pick a session and layer. Show, hide, raise, lower, clear or remove the layer. Select a mark by its coordinates, text or image size, then select **Delete**. Use Left or Esc to go back. Undo and redo belong to the session. Deleting the last mark leaves Undo available on the session page. Empty drawings without saved copies disappear from the overview.

Visible ink appears in desktop screenshots and recordings, including model captures. Capturing only an application window can omit the overlay. A safety stop or `force-stop` withdraws ink and saves untimed marks in memory. Wait for the user before restoring. Choose **Restore available drawings** to recover the latest saved drawing in each empty session. Quitting Harness releases drawings and history.

The running app owns a separate board from `cyberhand use`. `cyberhand-harness annotate` targets the pin by default or a temporary drawing before the first pin. Set `--session UUID` to choose another drawing. Pass `--display ID` before the operation for output-local pixels. Without it, use desktop pixels.

```sh
cyberhand-harness annotate overview
cyberhand-harness annotate arrow 70 80 220 160 --layer steps
cyberhand-harness annotate image crop.jpg 130 240 --scale 2 --layer steps
cyberhand-harness annotate copy 280 0 --layer steps --to-layer example
cyberhand-harness annotate list
cyberhand-harness annotate move 20 0 --id STROKE_ID
cyberhand-harness annotate delete STROKE_ID --layer steps
cyberhand-harness annotate undo
cyberhand-harness glass-annotations off --temporary
```

Use the same drawing operations as `cyberhand use annotate --help`. `batch -` accepts a JSON array on stdin. Prefer `image FILE X Y` for PNG or JPEG files up to 8 MiB. `stash-all` and `restore-all` span the running app. Native Wayland requires layer-shell and has no global Esc listener. Use the menu or `cyberhand-harness annotate stash-all` there.

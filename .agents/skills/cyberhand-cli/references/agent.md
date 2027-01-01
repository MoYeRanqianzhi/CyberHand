# Run the main agent

```sh
cyberhand agent --no-shell --output summary.md "Write one Markdown report" "@March orders.csv"
cyberhand agent --no-shell --continue "Which rows need review?"
```

Read `status`, `message`, `sources`, `workspace` and `files`. Check `model`, `effort`, `speed`, `usage` and `retries` for the completed request. `--output` exports one completed file to a new path. Resume with `--session UUID` to reuse the workspace. Reattach media for another inspection.

For a fresh HTTP conversation, expect one extra naming request to the same model. It can include the submitted attachments again. Read the optional `title` and separate `title_usage` fields. Use the UUID for resume. A display title can change.

## Input

- Use `@path` for attachments, `"@path with spaces"` for a quoted argument and `@@` for a literal at sign.
- For a spoken instruction use `cyberhand agent --voice request.wav`. To analyze audio, attach it to a question. Both require `audio` input. Harness uses `live_audio` for its live microphone.
- Pipe an ordered message to `cyberhand agent --json` on stdin.

```json
{
  "content": [
    {"type": "text", "text": "Compare the recording with the minutes."},
    {"type": "audio", "path": "meeting.wav"},
    {"type": "text", "path": "minutes.md"}
  ]
}
```

Use `text`, `image`, `audio` or `video`. Local media paths are encoded automatically. For inline media replace `path` with `mime` and Base64 `data`. Set top-level `"voice":true` with one audio part for a spoken instruction. The model and API must accept the input. The CLI never transcribes.

The session JSONL contains submitted speech, including recordings behind a checkpoint. Protect the unencrypted journal. To back up speech, copy the JSONL byte for byte and keep its filename. Resuming sends active speech to the selected model. For `unsupported_modality` with `source=history`, choose a compatible model or start a new session.

## Tools available to the model

The `agent` model can coordinate ordinary subagents. The native `browser` and `run` model tools belong to Harness. For command-line automation use [browser commands](browser.md) or [a script](run.md) directly.

Use `ch agent --ultrahand "task"` to encourage parallel delegation by the lead agent. Set `agent.ultrahand` in `config.json` to enable it by default or pass `--ultrahand=false` for one request. This preference keeps the selected reasoning level and respects `agent.max_subagents`, including zero.

For a long task, check `ch models` for `supports_persistent`. Only declare this capability on an `openai-responses` deployment supporting persistent reasoning and the hosted clock. Use `ch agent --persistent "task"` or set `agent.persistent` in `config.json`. Each request has up to 24 hours across tools, retries and compaction. Usage may increase. Pass `--persistent=false` to use the saved effort. Ultrahand remains independent.

- Use `read` for files, media, the session journal and skills. Use `write` or `edit` for text in an existing directory. Relative paths start in the session workspace. Absolute paths are allowed by default. For `--output`, deliver exactly one workspace file.
- To revisit speech, read the current journal and find an event with `details.speech`. Read the same path with `"modality":"audio"` and the event's numeric `id` as `offset` to hear that recording once.
- Use `computer_use` for ordered actions. `computer_exec` appears when `exec.model` has a valid route. Its `input` choices reflect the available modes. A text-only worker can use accessibility. Use native search or `websearch`, `webfetch` and `mcp` as configured.
- Use `annotate` with an `edits` array for [screen annotations](desktop.md#screen-annotations). Each agent owns its conversation's drawing. For an image supply `path` with the same file access as `read`, or `"screenshot":true` for the latest still screenshot in this task. Use `{"edits":[{"type":"list"}]}` to check IDs and pass `next_offset` as `offset` for more.
- For more text from `webfetch`, keep the original URL and pass `next_offset` as `offset` in the same task. Omitting it or using zero opens the page again and may incur another charge.
- List MCP tools with `{"server":"catalog"}`. Then call `{"server":"catalog","tool":"lookup","arguments":{"id":"7"}}`. Images and audio arrive as native attachments on the next turn. After a disconnection verify effects before repeating a call. Configured MCP programs retain user permissions with `--no-shell`.
- `shell` runs as the current user in the session workspace. Use the syntax of the interpreter shown in the environment. Check `exit_code` and any partial effects before retrying. Set `timeout_s` to change its 60-second default. Timeouts include the output already read. Long streams retain their beginning and end. `--no-shell` disables it for this request and its children.
- Start a `subagent` with `{"action":"start","task":"Check the totals"}`. A worker can delegate further. Use `{"action":"send","id":"TASK_ID","task":"Include tax"}` while your child runs. If all slots are busy, continue locally or wait for your own workers.
- Keep the returned `session` and `session_log`. Use `read({"session":"SESSION_UUID"})` for your own or a direct child's history, including archived events. After the child finishes or stops, use `subagent({"action":"start","resume":"SESSION_UUID","task":"Check refunds"})`. The session persists and each start returns a fresh task `id`. Set `model` to override the previous profile.
- For shell and desktop tasks use `"background":true` to get an ID immediately. `wait({})` returns the next completion or `idle`. `stop({"id":"TASK_ID"})` cancels a task you started and all its descendants.
- Call `compact` alone with `{}`, a `prompt` or a prepared `summary`. Finish with `handoff` alone, supplying `completed`, `text` and optional `files`. The CLI reports `done` or `handoff`.

Check `error` and any `message` before repeating an action. A failed screenshot can follow successful input. Inspect `executed` and the zero-based `failed_index` when present. For a truncated worker report, read its `session` and follow `next_offset`.

## Desktop pointers

Use `computer_use` with `{"observe":"list-windows"}` to find a target. For a background control, request `{"pointer_id":"orders","window_id":"ID","observe":"snapshot"}`, then reuse the same pointer and window with `"actions":[{"type":"click","ref":"REF"}]`. A delegated `computer_exec` task with `window_id` or `app` also uses accessibility by default.

`pointer_id` identifies control references and history. The default `main` pointer displays the configured name. Other pointers display a safe ID or a numbered label. A rejected target leaves the previous name intact. On either tool, use `cursor_name` (up to 32 characters) to give that pointer a public name for the task and `cursor_summary` (up to 48 characters) to describe only this step. Keep private details out of both. Neither changes the session title or target.

When the built-in main agent offers `"observe":"live"`, use it for a changing foreground display. It samples the selected monitor during one coordinate batch. Inspect the last frame on the next turn before continuing. Previews may be downscaled. Use `live.display_size` for physical coordinates. The frame cache expires with the observation. Use screenshots or accessibility to confirm uncertain results.

Use different pointer names and distinct window IDs to work concurrently. The `pointers` result maps names to reusable desktop session IDs. Use the task's `id` for cancellation. Physical gestures share the system pointer and keyboard.

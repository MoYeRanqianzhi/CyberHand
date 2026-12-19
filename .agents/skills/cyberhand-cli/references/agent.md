# Run the main agent

```sh
cyberhand agent --no-shell --output summary.md "Write one Markdown report" "@March orders.csv"
cyberhand agent --no-shell --continue "Which rows need review?"
```

Read `status`, `message`, `sources`, `workspace` and `files`. `--output` exports one completed file to a new path. Resume with `--session UUID` to reuse the workspace. Reattach media for another inspection.

## Input

- Use `@path` for attachments, `"@path with spaces"` for a quoted argument and `@@` for a literal at sign.
- For a spoken instruction use `cyberhand agent --voice request.wav`. To analyze audio, attach it to a question.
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

Submitted speech stays in the session until compacted. Keep the matching `.voice` files alongside the journal in `agent/sessions/`. Resuming sends active speech to the selected model. For `unsupported_modality` with `source=history`, choose a compatible model or start a new session.

## Tools available to the model

- Use `read` for files, media, the session journal and skills. Use `write` and `edit` in the workspace.
- Use `computer_use` for ordered actions or `computer_exec` to delegate with `exec.model`. Use native search or `websearch`, `webfetch` and `mcp` as configured.
- `shell` runs as the current user. Set `timeout_s` to change its 60-second default. `--no-shell` disables it for this request and its children.
- Start or guide a `subagent` with `start` or `send`. For shell and desktop tasks use `"background":true` to get an ID immediately. `wait({})` returns the next completion or `idle`. `stop({"id":"TASK_ID"})` cancels one task.
- Call `compact` alone with `{}`, a `prompt` or a prepared `summary`. Finish with `handoff` alone, supplying `completed`, `text` and optional `files`. The CLI reports `done` or `handoff`.

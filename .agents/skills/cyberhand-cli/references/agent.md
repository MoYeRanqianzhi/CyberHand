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

## Tools available to the model

- Use `read`, `write` and `edit` in the workspace. Shell runs with user privileges by default. `--no-shell` disables it for this request and its children.
- Use `computer_use` directly or `computer_exec` with an execution profile. Search, `webfetch`, `mcp` and skills follow configuration.
- Start or guide children with `subagent` actions `start` and `send`. Shell and both desktop tools accept `"background":true`. Shell defaults to 60 seconds. Set `timeout_s` for longer commands.
- `wait({})` returns the next completion or `idle`. Use `stop({"id":"TASK_ID"})` for one running task.
- `compact` accepts empty arguments, a `prompt` or a prepared `summary`. `handoff` finishes with `completed`, `text` and optional `files`. The CLI reports `done` or `handoff`.

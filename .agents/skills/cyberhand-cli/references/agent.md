# Run the built-in main agent

Use `agent` for one main-model request at a time. A file-only task needs no graphical desktop. Select a text-in, text-out model with tools through `agent.model` or `--model provider/model`. The execution profile does not supply this default.

```sh
cyberhand agent --no-shell --output summary.md "Write one Markdown report and return it" "@March orders.csv"
cyberhand agent --no-shell --continue "Which rows did you flag?"
```

Shell is enabled by default with the OS user's privileges. `--no-shell` applies to this request and its children. Repeat it on resume or set `agent.shell` to false. Desktop and configured MCP tools remain available. When already running inside CyberHand, use the current agent's tools for its own task. Only start a separate CLI agent if the user actually wants another invocation.

## Supply content

- Pair a regular attachment with a written task. Quote the whole `"@path with spaces"` argument. Paths resolve from the launch directory. Use `@@` for a literal at sign. Prefer structured input for arbitrary user text.
- Pipe one UTF-8 object into `cyberhand agent --json`. The following message sends a question, a recording to analyze and a text file in that order. Literal at signs inside JSON text are preserved.

```json
{
  "content": [
    {"type": "text", "text": "Compare the recording with the minutes."},
    {"type": "audio", "path": "meeting.wav"},
    {"type": "text", "path": "minutes.md"}
  ]
}
```

- For inline media, use `type`, `mime` and standard Base64 `data` in place of `path`. Local media paths are encoded automatically. Limit input to 64 parts and 32 MiB decoded, with at most 48 MiB of JSON.
- For a spoken instruction use `cyberhand agent --voice request.wav` or `{"voice":true,"content":[{"type":"audio","path":"request.wav"}]}` on stdin with `--json`. Supply exactly one recording. An audio attachment is material to analyze. This distinction does not enforce tool restrictions. The CLI neither records nor transcribes.
- Check both the model's declared input and the protocol. All three adapters support text and common images. Chat accepts WAV and MP3 audio plus MP4, WebM and MOV video. Responses accepts WAV, MP3, OGG, WebM and MP4 audio. Anthropic currently accepts text and images. On `unsupported_modality`, use the zero-based `index` to identify the part. Preserve the user's content and choice of provider.

## Track outcomes

Inspect `status`, `message`, `workspace`, `files` and `session`. The main model ends the run with `handoff`. A completed result is `done`. A request for input or takeover is `handoff`. `--output` exports one completed workspace file to a new path under an existing parent. Verify the actual file before declaring success.

`cyberhand agent --session UUID` resumes the main history in `agent/sessions` with the same `agent/workspaces/UUID` workspace. Use the actual ID. Reattach original media for another inspection. A separate `desktop_session` can be passed to `use` or `exec`.

## Reason about running tools

The following names refer to model tools within one run.

- `subagent` starts a child in the background. `shell`, `computer_use` and `computer_exec` accept `background: true` and return a task ID. Shell defaults to 60 seconds even in the background. Set `timeout_s` explicitly for longer work.
- `wait({})` returns the next completion or `idle` when nothing remains. Reports may also arrive between turns. `stop` with `{"id":"task-id"}` takes the task ID from the issuing model in the current run. Session IDs do not identify a running operation.
- `computer_exec` needs a configured execution model. One model runs one desktop task at a time. Drain remaining tasks or stop them before finishing. Resuming history does not relaunch jobs.
- Auto-compaction is enabled. To compact explicitly, call `compact` alone with empty arguments, a `prompt` to guide summarization or a complete `summary` to skip generation.

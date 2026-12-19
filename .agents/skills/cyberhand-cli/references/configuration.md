# Configure the CLI

Use the absolute `CYBERHAND_HOME` directory when set, otherwise `~/.cyberhand`. Choose one extension per basename, `.json` or `.jsonc`. Both accept comments and trailing commas. Merge only the requested fields into the existing file. Preserve comments, credentials and unrelated providers. Use a separate temporary configuration home to test a proposed configuration without replacing the user's files.

| File | Purpose |
| --- | --- |
| `config.json` | Main agent, executor, cursor and stop sequence |
| `models.json` | Optional provider catalog merged by provider name and model ID |
| `auth.json` | Optional private per-provider credentials |
| `app.json` | Desktop Harness preferences, ignored by the CLI |

Personal instructions, if requested, live in `~/cyberhand/AGENTS.md` without a leading dot. This location stays fixed when the configuration home changes.

## Start with the task

`use` needs only desktop settings, all optional. For an existing model profile choose it from `cyberhand models` and skip the custom catalog. The following example uses the two profiles defined below.

```json
{
  "agent": {"model": "example/main", "shell": false},
  "exec": {"model": "example/screen", "vision": "single"},
  "cursor": {"enabled": true, "required": false, "name": "CyberHand", "detail": "name"},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

- `--model` overrides the selected mode's profile. Main and execution defaults are independent. Effort precedence is `--effort`, the mode's `effort`, then the model's `default_effort`. Use an exact entry from `efforts`.
- `cursor.detail` or `--cursor-detail` accepts `pointer`, `name`, `title` or `summary`. A required cursor rejects `--no-cursor`. Coordinate cursors follow the real pointer. Accessibility cursors get separate colors or a remembered `--cursor-color '#BA4871'`.
- `stop.keys` accepts 1 to 32 separate keys in press order. Release between presses. The interval must be positive and limits each adjacent pair. The default is two Esc presses within 400 ms. Moving the mouse leaves control active. Only CyberHand's own key injections are filtered. The foreground app can also react to Esc.

## Add a custom provider

For `models.json`, substitute the real API root, deployment IDs, effort levels and supported input and output modalities. This example assumes a Chat Completions service. Keep keys outside the catalog.

```json
{
  "providers": {
    "example": {
      "api": "chat",
      "base_url": "https://models.example.com/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {
          "id": "main",
          "input": ["text", "image", "audio"],
          "output": ["text"],
          "tools": true,
          "efforts": ["low", "high"],
          "default_effort": "low",
          "context_window": 65536
        },
        {
          "id": "screen",
          "input": ["text", "image"],
          "output": ["text"],
          "tools": true
        }
      ]
    }
  }
}
```

| `api` | Path appended to the root | Effort field |
| --- | --- | --- |
| `chat` | `/chat/completions` | `reasoning_effort` |
| `openai` | `/responses` | `reasoning.effort` |
| `anthropic` | `/messages` | `output_config.effort` |

Use HTTPS or WSS for remote destinations. Loopback also permits HTTP or WS. Keep any required version prefix in the root. Set the named environment variable for the process. When that variable is unset, the provider can use a private `auth.json` entry shaped like `{"example":{"api_key":"local-value"}}`. Never display or commit actual secrets. Changing a built-in provider's destination requires an explicit key source. Set `api_key_env` on the model for a separate model URL or streaming endpoint.

Declare actual support only. `type` defaults to `chat`. The catalog can describe `omni`, `decision`, `image`, `video` and `tts` profiles. Declaring an output capability alone does not implement a generation endpoint. For Skydive, set `supports_skydive` to true, include `video` in `input` and set the full `skydive_url`. A compatible JPEG stream uses `jpeg_stream_url`. These routes apply to continuous observation.

## Extend the main agent

Only merge fields for available services and trusted programs into the existing `agent` object. The following is a separate `config.json` fragment.

```json
{
  "agent": {
    "skills": ["skills"],
    "mcp": {
      "catalog": {"command": "/opt/catalog/server", "args": ["--stdio"], "description": "Look up inventory"}
    },
    "search": {"base_url": "https://search.example.com/v1", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "https://fetch.example.com/v1", "api_key_env": "FETCH_KEY"}
  }
}
```

Skill roots resolve from the configuration home. Point to a skill folder or to its parent. A missing directory can block a request. MCP starts a trusted stdio program on demand with user privileges. A model's `web_search: true` takes precedence over the external search service. Native search failure does not switch providers. External services implement `POST /search` and `POST /fetch` respectively. Without a fetch service, the agent can read public HTTP(S) text directly.

Run `cyberhand models` offline to inspect the effective profile names, protocols, modalities and effort levels. It skips secrets, network access and Harness preferences. Check credentials and live capabilities separately only when a real request is in scope.

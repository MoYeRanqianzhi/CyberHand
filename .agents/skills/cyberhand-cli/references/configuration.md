# Configure the CLI

Use `~/.cyberhand` or the absolute `CYBERHAND_HOME`. Choose `.json` or `.jsonc` per file. Merge fields into existing settings. Optional personal instructions go in `~/cyberhand/AGENTS.md`.

## Select defaults in `config.json`

Use IDs from `cyberhand models`. The example uses the custom profiles below.

```json
{
  "agent": {"model": "example/main", "shell": false},
  "exec": {"model": "example/screen", "vision": "single"},
  "cursor": {"enabled": true, "required": false, "name": "CyberHand", "detail": "name"},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

- `agent` and `exec` each accept `effort`. Command flags override mode settings, which override model defaults.
- For `use` or `exec`, set `--cursor-detail` to `pointer`, `name`, `title` or `summary`. `--cursor-color '#BA4871'` assigns an accessibility color. `--no-cursor` hides the pointer unless `cursor.required` is true.
- Press `stop.keys` in order, releasing between presses. The default is two Esc taps within 400 ms.

## Add profiles in `models.json`

```json
{
  "providers": {
    "example": {
      "api": "chat",
      "base_url": "https://models.example.com/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {"id": "main", "input": ["text", "image", "audio"], "output": ["text"],
         "tools": true, "efforts": ["low", "high"], "default_effort": "low"},
        {"id": "screen", "input": ["text", "image"], "output": ["text"], "tools": true}
      ]
    }
  }
}
```

Use the service root and actual deployment IDs. Choose `chat` for Chat Completions, `openai` for Responses or `anthropic` for Messages. Supply the key through the named environment variable or private `auth.json` as `{"example":{"api_key":"YOUR_KEY"}}`.

Declare actual `input` and `output` modalities. For continuous video set `supports_skydive:true`, include `video` in `input` and specify `skydive_url` on the model. For realtime JPEG set `jpeg_stream_url`. Set the model's own `api_key_env` for authenticated streams. Omit effort for both realtime transports.

## Extend `agent` in `config.json`

```json
{
  "agent": {
    "skills": ["skills"],
    "mcp": {"catalog": {"command": "/opt/catalog/server", "args": ["--stdio"]}},
    "search": {"base_url": "https://search.example.com/v1", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "https://fetch.example.com/v1", "api_key_env": "FETCH_KEY"}
  }
}
```

Point `skills` to a skill directory or its parent, relative to the configuration home. MCP uses stdio. Set `web_search:true` on a capable model to prefer native search. Otherwise configure `search`. Omit `fetch` for direct public web reads.

# Configure the CLI

Use `~/.cyberhand` or the absolute `CYBERHAND_HOME`. Choose `.json` or `.jsonc` per file. Merge fields into existing settings. Optional personal instructions go in `~/cyberhand/AGENTS.md`.

## Select defaults in `config.json`

Choose an ID from `cyberhand models`. For the built-in `opencode-go/deepseek-v4.1-flash`, set `OPENCODE_API_KEY`. The example uses the custom profiles below.

```json
{
  "agent": {"model": "example/main", "shell": false},
  "exec": {"model": "example/screen", "vision": "single"},
  "cursor": {"enabled": true, "required": false, "name": "CyberHand", "detail": "name"},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

- `agent` and `exec` each accept `effort`. Command flags override mode settings, which override model defaults. A different profile uses its own levels. The desktop app can save independent choices in `app.json`.
- On Windows and X11, set `--cursor-detail` for `use` or `exec` to `pointer`, `name`, `title` or `summary`. `--cursor-color '#BA4871'` assigns an accessibility color. `--no-cursor` hides the pointer unless `cursor.required` is true.
- On Windows and X11, press `stop.keys` in order, releasing between presses. The default is two Esc taps within 400 ms.
- Wayland shares the system pointer and has no global stop shortcut. Use Ctrl+C or end desktop sharing. `cursor.required` rejects an operation that cannot display the required overlay.

## Add profiles in `models.json`

```json
{
  "providers": {
    "example": {
      "api": "openai-completions",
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

For `qwen-realtime`, set `base_url` to the full WSS path without query parameters. The client appends `model`. Omit reasoning effort and hosted search. In `input`, `audio` accepts completed recordings and files, `live_audio` lets Harness send microphone audio before submission and `live_video` enables live desktop frames. In `output`, `live_audio` enables streamed speech independently. Video files are unsupported.

Use the service root and actual deployment IDs. Choose `openai-completions` for Chat Completions, `openai-responses` for Responses or `anthropic-messages` for Messages. Supply the key through the named environment variable or private `auth.json` as `{"example":{"api_key":"YOUR_KEY"}}`.

List the levels the deployment accepts in `efforts`. Choose one with `default_effort` or set it to `null` to defer to the provider. If omitted, supported OpenAI-compatible profiles can use the Codex catalog default, such as `low` for `gpt-6.3-astra`. Check the resolved value with `cyberhand models`.

Set `type` (default `chat`) and declare supported modalities independently in `input` and `output`. Use `text`, `image`, `audio` or `video` for messages and files. Set `context_window` and `max_tokens` to the deployment limits. The catalog can describe generators. The CLI agent requires text and tools.

Each model can override its provider's `api`. Use `openai-asr`, `deepseek-asr` or `elevenlabs-asr` for dedicated `asr` profiles, and the corresponding `-tts` protocols for `tts`. A `chat` or `omni` profile keeps its language protocol even when it can speak. Harness selects services in `app.json`. The CLI sends supported audio directly and never transcribes it.

If the provider publishes a cache lifetime, set `cache_ttl_minutes` on the model for optional Harness idle compaction. This field alone schedules no requests.

For a dedicated Skydive profile set `"type":"skydive"`, text input and output, `live_video` input and either a full HTTPS signaling URL in `skydive_url` or a discovery base in `skydive_backend_url`. This enables `supports_skydive` by default. Omit language tools and hosted search. A profile with an additional language API can set `"supports_skydive":true` with a fixed signaling URL. Reserve `video` for files. Skydive accepts a listed effort level. Realtime JPEG uses `jpeg_stream_url` and takes no effort setting.

Use the model's own `api_key_env` for a fixed bearer key. For native sign-in on a dedicated profile, replace that field with a `skydive_oauth` object containing the issuer's `issuer`, registered `client_id`, optional `scope` and `redirect_port` (0 for a temporary port). Sign in locally with `cyberhand-harness skydive login --model PROVIDER/MODEL`. Use `skydive status` with the same selector to check the saved login offline and `skydive probe` to check a discovery backend's assignment and usage. Leave login links, device codes and grants out of agent prompts.

`exec` sends screen video and receives desktop commands without capturing microphone or system audio. Harness selects the `/skydive` profile separately with `skydive` in `app.json`. It also requires `live_audio` in both `input` and `output`.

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

Point `skills` to a skill directory or its parent. Relative paths start at the configuration home. MCP uses stdio.

Set `"web_search":true` on a capable model for hosted search. Direct DeepSeek Chat uses `deepseek_web_search`. Other Chat gateways must support `web_search_options`. With hosted search off, configure `agent.search` to expose `websearch`. Use separate credentials for DeepSeek-compatible `/search` and `/fetch` services. The DeepSeek base URL for those endpoints is `https://api.deepseek.com/v1/tools`. Omit `fetch` for direct public web reads. The main model's optional usage counters exclude independent services and child agents.

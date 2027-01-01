# Configure the CLI

Use `~/.cyberhand` or the absolute `CYBERHAND_HOME`. Choose `.json` or `.jsonc` per file. Merge fields into existing settings. Each key must be unique within its object. Optional personal instructions go in `~/cyberhand/AGENTS.md`.

## Select defaults in `config.json`

The catalog starts empty. Define the provider and deployments in `models.json`, then choose a full ID from `cyberhand models`. Credentials alone never register a provider. If Harness is installed, `cyberhand-harness providers` opens a visual editor for this same catalog. **Use model** changes only the Harness selection. The example uses the profiles below.

```json
{
  "agent": {"model": "example/main", "shell": false},
  "exec": {"model": "example/screen", "vision": "single"},
  "cursor": {"enabled": true, "required": false, "name": "CyberHand"},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

- `agent` and `exec` each accept `effort` and `speed`. Command flags override mode settings, which override model defaults. A different profile uses its own levels. The desktop app can save independent choices in `app.json`.
- An ID without a provider prefix refers to an inline `models` entry in `config.json` or `config.jsonc`. A plain `base_url` defaults to text input. Declare `input` explicitly before using images.
- `agent.max_subagents` limits concurrent workers across all levels of one request. The default is 4, excluding the main agent. Set it to 0 to disable subagents and Harness workflows. Model delegation through `computer_exec` is independent.
- `agent.file_access` defaults to `full` for local files. Use `workspace` to restrict file tools and deliverables to the session directory. Your journal, direct children's journals and listed skills remain readable. Control Shell separately with `agent.shell` or `--no-shell`. MCP and desktop access are independent.
- Shell defaults to enabled. `agent.shell_program` defaults to `auto`. Windows tries Git Bash, PowerShell 7, Windows PowerShell and cmd in order. Linux and macOS prefer Bash and fall back to sh. Choose `git-bash`, `pwsh`, `powershell`, `cmd`, `bash`, `sh` or an absolute executable path without arguments. Custom shells other than PowerShell and cmd must accept `-c`.
- On Windows, macOS and X11, set `--cursor-detail` for `use` or `exec` to `pointer`, `name`, `title` or `summary`. With no explicit setting, `use` shows the name and model-driven tasks show the title and activity too. Set `cursor.detail` to `name` to hide task details when sharing a screen. `--cursor-color '#BA4871'` assigns an accessibility color. `--no-cursor` hides the pointer unless `cursor.required` is true.
- On Windows, macOS and X11, press `stop.keys` in order, releasing between presses. The default is two Esc taps within 400 ms.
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

For `qwen-realtime`, use the deployment's full WSS path as `base_url` without query parameters. The client appends `model`. For Qwen3.8 Omni Realtime on Alibaba Cloud Model Studio, use the workspace-specific host for the key's region. Omit reasoning effort and hosted search. In `input`, `audio` accepts completed recordings and files, `live_audio` lets Harness send microphone audio before submission and `live_video` enables live desktop frames. In `output`, `live_audio` enables streamed speech independently. Video files are unsupported.

Use the actual deployment IDs. For `openai-completions` and `openai-responses`, include the provider's version prefix in `base_url` when required. For `anthropic-messages`, use the service root without `/v1`, such as `https://api.anthropic.com`. Keep any gateway prefix. CyberHand appends `/v1/messages`. Supply the key through the named environment variable or private `auth.json` as `{"example":{"api_key":"YOUR_KEY"}}`.

Messages requests use `x-api-key`. ElevenLabs speech uses `xi-api-key`. Other model protocols and live screen connections use Bearer authentication. Inline profiles and deployments with separate destinations require their own `api_key_env` for authentication.

List the levels the deployment accepts in `efforts`. Choose one with `default_effort` or set it to `null` to defer to the provider. If omitted, supported OpenAI-compatible profiles can use the Codex catalog default, such as `low` for `gpt-6.3-astra`. Check the resolved value with `cyberhand models`.

Declare only supported HTTP tiers in `speeds`, for example `["standard","fast","ultrafast","flex"]`. Choose a listed `default_speed` or omit it to leave the request unmodified. Use `--speed fast` for one task. Chat and Responses send `service_tier` with `priority` for fast and `default` for standard. Messages uses `speed` and adds the fast beta header when required. Other declared tier names pass through unchanged. Include `ultrafast` only if the endpoint accepts that literal ID. Faster tiers can cost more. Do not infer support or prices from the model name. Compare the requested `speed` to the last response's optional `reported_tier`. For example, a request for `fast` can return `default`.

Include `"none"` in `efforts` only if the deployment supports turning reasoning off. Use `--effort none` for one task or set `"default_effort":"none"` on the model. If the agent uses persistent reasoning, also pass `--persistent=false` for that task. CyberHand translates `none` for each protocol.

Set `type` (default `chat`) and declare supported modalities independently in `input` and `output`. Use `text`, `image`, `audio` or `video` for messages and files. Set `context_window` and `max_tokens` to the deployment limits. The catalog can describe generators. The CLI agent requires text and tools.

Each model can override its provider's `api`. Use `openai-asr`, `deepseek-asr` or `elevenlabs-asr` for dedicated `asr` profiles, and the corresponding `-tts` protocols for `tts`. Set `base_url` to `https://api.elevenlabs.io` for ElevenLabs or `https://api.deepseek.com` for DeepSeek speech. A `chat` or `omni` profile keeps its language protocol even when it can speak. Harness selects services in `app.json`. The CLI sends supported audio directly and never transcribes it.

If the provider publishes a cache lifetime, set `cache_ttl_minutes` on the model for optional Harness idle compaction. This field alone schedules no requests.

For continuous video set `"supports_skydive":true`, include `video` in `input` and specify `skydive_url` on the model. For realtime JPEG set `jpeg_stream_url`. Set the model's own `api_key_env` for authenticated streams. Omit effort and speed for both realtime transports.

## Extend `agent` in `config.json`

```json
{
  "agent": {
    "skills": ["~/.agents/skills"],
    "disable_default_skills_dir": false,
    "mcp": {"catalog": {"command": "/opt/catalog/server", "args": ["--stdio"]}},
    "search": {"base_url": "https://search.example.com/v1", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "https://fetch.example.com/v1", "api_key_env": "FETCH_KEY"}
  }
}
```

CyberHand reads `~/.cyberhand/skills/` by default, or `skills/` under `CYBERHAND_HOME` when set. A missing default directory is fine. Add existing directories to `agent.skills` using absolute paths or `~/` for the user home. Each entry can contain `SKILL.md` directly or in its immediate subdirectories. Set `agent.disable_default_skills_dir` to `true` to skip only the default directory. Explicit paths and bundled Harness guides remain available.

MCP uses stdio.

Set `"web_search":true` on a capable model for hosted search. Direct DeepSeek Chat uses `deepseek_web_search`. Other Chat gateways must support `web_search_options`. With hosted search off, configure `agent.search` to expose `websearch`. Omit `fetch` for direct public web reads. The main model's optional usage counters exclude independent services and child agents.

Set `base_url` and `api_key_env` separately for `agent.search` and `agent.fetch`. Both accept `https://api.deepseek.com` and resolve under `/v1/tools`. For compatible gateways, use the tools directory. CyberHand appends only `/search` or `/fetch`.

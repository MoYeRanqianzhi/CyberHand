# Configure CyberHand Harness

## Find the active files

Use the absolute directory in `CYBERHAND_HOME`, otherwise `~/.cyberhand`. The already-running process keeps its own environment. Opening another editor from a different directory does not create a separate profile. Preserve existing fields and comments. Each basename accepts either `.json` or `.jsonc`, including comments and trailing commas. Having both versions is an error.

| File | Change here |
| --- | --- |
| `app.json` | Saved pin, shortcuts, glass pointer, microphone, dictation, speech output and voice wake |
| `config.json` | Default main model, effort, tool policy, optional execution model, shared stop and cursor rules |
| `models.json` | Optional provider URLs, protocols and actual model capabilities |
| `auth.json` | Private provider credentials if environment variables are unavailable |

Use `/settings` for a local preference. Click or press Enter to save one setting and preserve surrounding JSONC. Press S for this process only. `/mic` opens the input device list. `/model` and `/effort` change the running selection. To persist those defaults edit `config.json`. Reload deliberate file edits with `/reload` when idle, then check `/status`. Reload clears temporary overrides.

## Edit desktop preferences

Default fields in `app.json` are shown below. Preserve any existing `pinned_session` when changing another setting.

```json
{
  "wake": {"keys": ["alt+x"], "interval_ms": 400},
  "attach": {"keys": ["alt+shift+x"], "interval_ms": 400},
  "glass_cursor": true,
  "microphone": null
}
```

- Set either shortcut to `null` to disable it. Each element is one chord. For two taps use `"keys": ["alt+x", "alt+x"]`. Release X between taps. An interval limits adjacent presses. A held key does not count twice.
- Use 1 to 32 steps and a positive interval in milliseconds. Letters, digits and Space require Ctrl, Alt or Super. Shift can be added. F1 through F24 can stand alone. Keep the wake and attach chord sets disjoint. On a failed change, check the active binding before trying another.
- `glass_cursor: false` restores the ordinary coordinate pointer for Harness actions. It leaves accessibility cursor colors and standalone CLI control unchanged. The shared cursor policy still applies.
- `microphone: null` follows the system default. Select a specific device through `/mic` to save its opaque system ID. An offline device produces a warning without switching to another input.
- `pinned_session` accepts an existing canonical main UUID. Prefer `/pin` with the full ID from the intended main journal under `agent/sessions`. A desktop UUID or running task ID cannot select a main conversation.

## Select a model

Check the available profiles through `/model` or, when the CLI is present, `cyberhand models`. These lookups are offline. An existing profile only needs a selection. This `config.json` example uses a custom profile and explicitly disables Shell. Shell is otherwise enabled with user privileges. Disabling it leaves desktop tools and configured MCP programs available.

```json
{
  "agent": {"model": "example/main", "effort": "low", "shell": false},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

Stop keys are individual key presses. The global wake and attach shortcuts accept chords. To enable desktop delegation, additionally set `exec.model` to a compatible execution profile. Harness always uses the main profile for the conversation.

For a new provider, merge a definition like this into `models.json`. Substitute the actual root, model ID, supported inputs and effort names. Omit the effort settings if the deployment has none.

```json
{
  "providers": {
    "example": {
      "api": "chat",
      "base_url": "https://models.example.com/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {"id": "main", "tools": true, "input": ["text", "image"], "output": ["text"], "efforts": ["low", "high"]}
      ]
    }
  }
}
```

Choose `chat`, `openai` or `anthropic` for Chat Completions, Responses or Messages. CyberHand appends the API path to the root. The main profile needs text input, text output and tools. Declare `audio` only for a supported deployment and adapter. Supply the secret through the named process environment variable. Avoid placing a key in the URL, app settings or logs.

## Diagnose a failed launch

Check the active profile, duplicate extensions and conflicting shortcuts before changing anything. Windows needs a graphical desktop. Linux requires X11, appropriate fonts and Vulkan or OpenGL ES. Without an X11 compositor, the app uses a sampled background and SHAPE for rounded outlines. A missing tray host leaves commands and shortcuts available. Use `/show` for a local display check. A rendered demo cannot verify inference or credentials.

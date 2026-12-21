# Harness settings

Use `~/.cyberhand` or the absolute `CYBERHAND_HOME` directory. Choose `.json` or `.jsonc` per file. Merge edits and use `/reload` when idle.

## Desktop preferences

In `/settings` or `/mic`, click or press Enter to save. Press S to apply until reload or exit. These are the `app.json` defaults.

```json
{
  "wake": {"keys": ["alt+x"], "interval_ms": 400},
  "attach": {"keys": ["alt+shift+x"], "interval_ms": 400},
  "glass_cursor": true,
  "microphone": null
}
```

- On Wayland the app leaves the global shortcuts and glass cursor settings inactive. Bind `cyberhand-harness` in the compositor to recall it from the keyboard.
- Reopening the editor, `/new`, `/stop` and `/reload` keep the same Wayland permission. The system sharing indicator can stay visible between tasks. End sharing in the desktop or quit Harness to release it.
- Set either shortcut to `null` to disable it. Each entry is a chord. Use `["alt+x","alt+x"]` for two taps within the interval. Give wake and attach distinct chords.
- Set `glass_cursor` to `false` for the ordinary coordinate pointer. `microphone` takes a device ID or `null` for the system default.
- The first accepted task saves `pinned_session`. Use `/new`, `/resume` or `/pin` to change it, or set an existing main conversation UUID and reload.

## Shared model defaults

Use `/model` to choose a profile. For the built-in `opencode-go/deepseek-v4.1-flash`, set `OPENCODE_API_KEY` before launch. Save defaults in `config.json`. Shell defaults to enabled. Add `exec.model` to allow desktop delegation.

```json
{
  "agent": {"model": "example/main", "effort": "low", "shell": false},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

For a custom profile, set the API root, supported inputs, outputs and effort levels in `models.json`. Choose `chat`, `openai` or `anthropic` for Chat Completions, Responses or Messages. Supply the key through the named environment variable or private `auth.json` as `{"example":{"api_key":"YOUR_KEY"}}`.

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

# Harness settings

Use `~/.cyberhand` or the absolute `CYBERHAND_HOME` directory. Choose `.json` or `.jsonc` per file. Merge edits and use `/reload`. Reload waits for active tasks, recordings, transcription and compaction to finish. Newer temporary choices survive a queued reload.

## Desktop preferences

Open `/settings` from the editor or choose **Settings** in the tray. Use `/mic` for the microphone list. The options to keep the editor open after sending and to [record after a reply](voice.md) are independent. Both default to off.

Use **User voice** or `/user-voice` to manage the optional [voice sample](voice.md#user-voice). It is stored separately from `app.json`. Changes take effect on the next task or call without a reload.

On Windows, macOS and X11, choose **Keyboard shortcuts** or enter `/shortcuts` directly. Select an action with Up or Down, press Enter or Right, then press a new combination and choose a single or double press. Esc, Left or **Back** returns one level with the same action selected.

For saved preferences, click or press Enter to save. Press S to apply until reload or exit. These are the `app.json` defaults.

```json
{
  "wake": {"keys": ["alt+x"], "interval_ms": 400},
  "attach": {"keys": ["alt+shift+x"], "interval_ms": 400},
  "quote": null,
  "snip": null,
  "focus": {"keys": ["alt+z"], "interval_ms": 400},
  "dismiss": {"keys": ["alt+d"], "interval_ms": 400},
  "dismiss_all": {"keys": ["alt+shift+d"], "interval_ms": 400},
  "hide_all": {"keys": ["alt+h"], "interval_ms": 400},
  "force_stop": {"keys": ["ctrl+alt+x"], "interval_ms": 400},
  "toggle_input": {"keys": ["alt+s"], "interval_ms": 400},
  "voice_once": {"keys": ["alt+v"], "interval_ms": 400},
  "pause_recording": {"keys": ["alt+space"], "interval_ms": 400},
  "resume_recording": {"keys": ["alt+c"], "interval_ms": 400},
  "retake_recording": {"keys": ["alt+r"], "interval_ms": 400},
  "glass_cursor": true,
  "glass_annotations": true,
  "uniform_text": false,
  "frosted_glass": false,
  "smooth_pointer": true,
  "keep_open_after_send": false,
  "auto_record_next_turn": false,
  "microphone": null
}
```

- On Wayland the app leaves the global shortcuts and glass cursor settings inactive. Bind `cyberhand-harness` in the compositor to recall it from the keyboard.
- Reopening the editor, `/new`, `/stop` and `/reload` keep the same Wayland permission. The system sharing indicator can stay visible between tasks. End sharing in the desktop or quit Harness to release it.
- Set any shortcut to `null` to disable it. Each entry is a chord. Use `["alt+x","alt+x"]` for two taps within the interval. Keep chords distinct across actions. Recording controls are registered only when available. Check `shortcut_conflicts` in `cyberhand-harness status` if another app uses a key.
- Set `glass_cursor` to `false` for the ordinary coordinate pointer. `microphone` takes a device ID or `null` for the system default.
- Set `glass_annotations` to `false` for plain [screen annotations](editor.md#screen-annotations). This setting defaults to true and is independent of the pointer. Pinned images keep their original colors.
- Omit `traffic_lights` to follow the platform default, on for macOS and off elsewhere. Set it to `true` for translucent red, yellow and green controls. The provider window supports close, minimize and maximize or restore. Yellow hides the live Show stack without reading it. Fixed cards with only a close action show red alone.
- Set `uniform_text` to `true` for one text color based on the system theme. The default adapts to the background under each pixel. Set `frosted_glass` to `true` to reduce background detail. These choices are independent and take effect immediately. Check all three appearance values with `chh status`.
- Set `smooth_pointer` to `false` to move directly to targets. Motion is independent of pointer appearance. The setting applies to the next agent request, including its delegated desktop actions.
- The first accepted task saves `pinned_session`. Use `/new`, `/resume` or `/pin` to change it, or set an existing main conversation UUID and reload.

## Providers and models

Run `chh providers` or enter `/providers` in the editor. You can also open **Providers and models** from `/settings`. With Harness stopped, the command opens only the settings window. Closing it exits without starting the resident app.

Drag empty space in the glass header to move the window, double-click it to maximize or restore, and drag an edge to resize. In a resident session, `chh hide-all` keeps unsaved edits. Run `chh providers` again to return to the form.

1. Choose **Add provider** and enter an ID, protocol and base URL. Use a key variable or store a local key in `auth.json`. Leaving a saved key blank keeps it. Clear it before changing the provider URL.
2. Add a model with its service ID, input and output modalities, tool support and effort levels. **Advanced settings** includes per-model endpoints, live screen routes and prices. Saving updates the shared `models.json` or `models.jsonc` locally.
   Check each supported effort level or choose **Custom level** for a provider-specific ID. Check **Off** to declare that the deployment supports disabling reasoning (`"none"` in `efforts`). Use the arrow keys and Space or Enter to toggle rows, then Esc to close the list. The separate default selector returns to **Automatic** if you uncheck its selected level.
3. Choose **Use model** for a tool-capable language model with text input and output. This saves the Harness selection in `app.json`. CLI defaults stay unchanged.

Open a provider's model card to edit, duplicate or delete it. A duplicate needs a new ID. Switch active selections before removing a model. Ctrl+F searches, Ctrl+Shift+N adds a provider, Ctrl+N adds a model, Ctrl+S saves, Esc goes back and F5 reloads a catalog changed on disk.

Inline profiles appear under their source file, `config.json` or `config.jsonc`. Search by alias, display name or service ID. You can select these profiles here. Edit their definitions in the file and press F5.

After changing files outside the editor, check the destination and run `chh reload` before sending. A changed deployment can return `reload_required` even when its ID is unchanged. Check `chh status` for `unavailable_services`. Repair a missing or incompatible speech or transcription model independently of the main model.

Saving in the editor or pressing F5 keeps valid temporary levels across models. A full reload clears temporary choices. If `config_valid` is false, check `selection_error`. Use `chh model` to find a replacement for a missing model. For `unsupported_effort`, pick an available level or run `chh effort default` before sending.

## Shared model defaults

Use `/model`, `/effort` and `/speed` to choose a profile, reasoning level and inference tier. Enter saves the choice, S keeps it until reload or exit. Compatible changes take effect before the next inference. Changes made while files load or context compacts count too. A different destination, incompatible inputs, live streams or a smaller window that cannot fit the current conversation defer the switch to the next task. Check `profile_pending` and `active_model` in `chh status`. A recording keeps its original service. A spoken turn, correction or reply reaches its original model before a queued switch. The next model still receives active voice history. Changing effort on the same model does not wait for the microphone. Persistent and Ultrahand modes apply to new tasks. Harness stores its own overrides in `app.json`, for example `{"model":"example/main","efforts":{"example/main":"high"}}`. A null level selects the model default. Shared defaults live in `config.json`. Shell defaults to enabled. Add `exec.model` to allow desktop delegation.

Use `/ultrahand` to toggle proactive parallel work, or choose it in `/settings`. Run `chh ultrahand` to inspect and `chh ultrahand on --temporary` to enable for this session. The optional `app.json` boolean `ultrahand` overrides `agent.ultrahand`. It guides the lead agent when delegation is available, preserves effort and keeps the shared subagent limit.

Check `chh status` for `supports_persistent` before offering `/persistent` or `chh persistent on --temporary`. The model must declare `supports_persistent: true` in `models.json` and implement Responses persistent reasoning with the hosted clock. The `app.json` boolean `persistent` overrides `agent.persistent`. The saved effort returns when the mode is off. Switching to an unsupported model hides the controls and pauses the preference. Mode changes apply to the next request.

```json
{
  "agent": {"model": "example/main", "effort": "low", "shell": false},
  "stop": {"keys": ["esc", "esc"], "interval_ms": 400}
}
```

File tools and Show cards accept local paths by default (`agent.file_access` is `full`). Use `workspace` to restrict them to the session directory. Your journal, direct children's journals and listed skills remain readable. Shell, MCP and desktop permissions are independent.

Place local skills in `~/.cyberhand/skills/<name>/SKILL.md` or under the active `CYBERHAND_HOME/skills/`. To add directories, set `agent.skills` in `config.json` to an array of absolute paths or paths starting with `~/`. Set `agent.disable_default_skills_dir` to `true` to skip only the default directory. Explicit directories and bundled guides remain available.

Use `agent.shell_program` in `config.json` to select `auto`, `git-bash`, `pwsh`, `powershell`, `cmd`, `bash`, `sh` or an absolute executable path. The default `auto` tries Git Bash, PowerShell 7, Windows PowerShell and cmd on Windows, or Bash then sh on Linux and macOS. Reload when idle.

Set `agent.max_subagents` in `config.json` to limit concurrent workers across all levels of a request. The default is 4, excluding the main agent. Set it to 0 to disable delegation. Stopping a worker also cancels its descendants.

For `qwen-realtime`, set `base_url` to the full WSS path without query parameters. The client appends `model`. Omit reasoning effort and hosted search. In `input`, `audio` accepts finished recordings and files, `live_audio` sends the microphone while recording and `live_video` allows desktop sharing. Enable [live microphone input](voice.md) only when the user wants audio sent before submission. In `output`, `live_audio` enables streamed speech independently.

For a custom profile, set the API root, supported inputs, outputs and effort levels in `models.json`. For `openai-completions` and `openai-responses`, include the provider's version prefix in `base_url` when required. For `anthropic-messages`, use the service root without `/v1`, such as `https://api.anthropic.com`. Keep any gateway prefix. CyberHand appends `/v1/messages`. Supply the key through the named environment variable or private `auth.json` as `{"example":{"api_key":"YOUR_KEY"}}`.

```json
{
  "providers": {
    "example": {
      "api": "openai-completions",
      "base_url": "https://models.example.com/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {"id": "main", "tools": true, "input": ["text", "image"], "output": ["text"], "efforts": ["low", "high"], "default_effort": "low", "cache_ttl_minutes": 60}
      ]
    }
  }
}
```

Set each model's `api` to override the provider default. Use the [voice guide](voice.md) to choose a dedicated ASR or TTS service or reuse an Omni deployment for speech. Input and output capabilities are independent.

In the model editor select only supported speed tiers. Add a gateway-specific ID with **Custom speed**. You can edit **Custom level** and **Custom speed** together. Enter adds the current row, Esc cancels it, and Save applies both visible drafts. Set `speeds` and optional `default_speed` per HTTP deployment in `models.json`. Run `chh speed` to inspect available tiers. Use `chh speed fast --temporary` for one process, or `/speed default` to reset a stale choice. In `/status`, select an unavailable model, effort or speed and press Enter to open its picker. If the catalog dropped both levels, repair them in either order. A saved selection lives in `app.json` under `"speeds":{"example/main":"fast"}`. A null entry restores the model default even when `agent.speed` is set. Without an entry only the configured main model inherits `agent.speed`. Faster tiers may cost more.

Run `chh effort` to compare the selected `effort` with `default_effort`. Choose **Off** or run `/effort none` to disable reasoning. Turn off persistent mode with `/persistent off` if active. Use `/effort default` to follow the model default. In `models.json`, set `default_effort` to a listed level such as `"none"`, omit it to allow a known recommendation, or set it to `null` for the provider default.

## Idle compaction

Set `cache_ttl_minutes` on the model only if its cache lifetime is known. Idle compaction is off until you add `idle_compact` to `app.json`. Use `{}` for the following defaults.

```json
{"idle_compact":{"before_minutes":5,"min_tokens":16384,"allow_cache_ttl_under_10_minutes":false}}
```

Harness may send one paid summary request for the pinned conversation if its context reaches the threshold and the model, service destination, effort and speed still match. It skips expired windows. A lifetime below ten minutes requires `allow_cache_ttl_under_10_minutes: true`. Always set a positive lead shorter than the lifetime, for example 2 minutes for a 5-minute cache. Use `/context` to inspect scheduling, `/compact [focus]` to compact manually, or set `idle_compact` to `null` to disable scheduling.

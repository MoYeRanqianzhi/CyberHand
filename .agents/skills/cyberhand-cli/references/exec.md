# Delegate desktop work

```sh
cyberhand exec --vision single "Find the delivery date. Ask if several orders match."
cyberhand exec --input accessibility --window-id ID "Read the selected order"
```

Choose a screen with `--display ID`, defaulting to the primary screen. The model acts within its image. Choose a window with `--window-id ID` or `--app NAME` for accessibility.

| Observation | Use |
| --- | --- |
| `--vision continuous` (default) | Skydive for capable profiles, otherwise JPEG frames |
| `--vision single` | One automatic screenshot per round |
| `--vision on-demand` | The model requests screenshots when needed |
| `--input accessibility` | Control trees over HTTP. Omit `--vision` |

After checking `reason` for a user stop, read `status` and `message`. `done` reports completion. `handoff` asks the caller to take over. Check the result in the same task, then delegate again if needed.

```sh
cyberhand use --session UUID screenshot
cyberhand exec --session UUID "Check the next order"
```

Repeat any target flags. Task notes persist across resumes. The executor can `read`, `write`, `edit`, `glob`, `grep`, `move` and `delete` notes. HTTP history compacts automatically.

A new standalone HTTP task also requests a short `title` from the same model. The request excludes the desktop observation. Check `title_usage` separately when returned.

Image-based execution with native tool calls also offers `annotate` on the observed display. Image pins use `"screenshot":true` with the current observation. The executor cannot supply file paths or choose a different drawing session. Use [screen annotations](desktop.md#screen-annotations) with the same task UUID to inspect or edit its ink.

The HTTP agent loop retries transient inference failures up to ten times. The first three retries are immediate unless the service asks it to wait. Later delays grow to one minute. If a desktop action may already have reached the target, inspect its effect before issuing another request.

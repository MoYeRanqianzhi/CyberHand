# Delegate a desktop goal

Use `exec` when the execution model can make the next desktop decisions. Describe the target, the observable result and where to stop. Make sure the selected service may receive the screen or control tree. Keep the task at the caller when it needs judgment the execution model lacks.

```sh
cyberhand models
cyberhand exec --vision single "Read the delivery date in the open order. Stop if several orders match."
```

Select `--model provider/model` if `exec.model` is unset or a different configured profile is needed. Only pass an effort offered by that profile. Coordinate input uses the primary display by default. Pass `--display ID` again on each call to use another screen. The model acts in the image it receives.

## Match the observation to the task

| Option | Observation |
| --- | --- |
| `--vision single` | Send one fresh screenshot automatically per round. A round can include multiple actions |
| `--vision on-demand` | Start with no image. A screenshot request supplies one image to the next round |
| `--vision continuous` | Default. Use Skydive when declared, otherwise continuous JPEG acquisition. HTTP sends the latest eligible frame per round. A configured JPEG WebSocket can receive frames during inference |
| `--input accessibility --window-id ID` | Use an HTTP model with fresh text control trees. Omit `--vision` and select the window from `use --input accessibility list-windows` |

Only the profile can declare Skydive support. Realtime JPEG and Skydive do not take an effort. Check `model`, `transport` and `frames` in the receipt when diagnosing unexpected routing. A connection error does not authorize forwarding the desktop to a different service.

## Continue or take over

Read `reason` before `status`. A user stop ends control. An optional `report` is the executor's closing explanation. A normal `handoff` can exit successfully while the task remains incomplete. Inspect `message` and decide whether to ask the user, observe again or make a direct action. `done` is the executor's completion report.

Use the same desktop UUID for a direct check and a subsequent delegation. This PowerShell example targets the primary screen.

```powershell
$result = cyberhand exec --vision single "Find the delivery date" | ConvertFrom-Json
if ($result.reason -eq "user_stop") { return }
if ($result.status -eq "handoff") {
    $result.message
    cyberhand use --session $result.session screenshot
}
```

Resume with `cyberhand exec --session UUID "Check the next order"` only after resolving the handoff. Replace `UUID` with the actual receipt value. Confirm the model and target again since resuming uses the current options and configuration.

HTTP history compacts automatically. The executor can store task notes via `write`, `edit`, `read`, `glob` and `grep`. Desktop history lives in `sessions/UUID.jsonl` under the configuration home. Preserve these append-only logs since event IDs refer to byte positions.

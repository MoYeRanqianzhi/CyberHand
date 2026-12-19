# Direct desktop control

Put request flags before the action. Supply each argument separately when spawning a child process. This keeps quotes and shell metacharacters in text literal. Run one action per `cyberhand use` call. A signed coordinate, a window ID and an accessibility reference have different meanings.

## Pick a target

```sh
cyberhand use list-displays
cyberhand use pointer
cyberhand use --input accessibility list-windows
```

The first two queries return `data.displays` and `data.at` without selecting a task. Use `data.windows` to find the intended application. Prefer a native control when it exposes the desired operation. Use pixels for canvases, games and other custom surfaces.

Windows requires an interactive desktop with permission to reach the target. Linux requires X11 and XTEST for physical input. Native controls use Windows UI Automation or AT-SPI on the Linux session bus. Several independent windows can accept accessibility operations concurrently. Only one operator can own physical input.

## Observe and translate pixels

```sh
cyberhand use screenshot
cyberhand use screenshot --region 120 80 640 360 --output review.jpg
cyberhand use screenshot --base64
```

These are independent examples. The default receipt gives an absolute JPEG `path`, original `width` and `height`, `display`, `origin` and a task `session`. Open the file with the caller's image reader. The OS manages temporary files. `--output` needs an existing parent and a new filename. `--base64` returns `jpeg_base64` in memory. Keep that field out of logs.

- With no display flag, a full screenshot covers the primary screen. Pointer actions use physical pixels across the desktop, including negative origins. Add the returned `origin` to an image point. A region must fit on one screen.
- With `--display ID`, repeat the flag on **every** call. A full image point is already local to the screen. For a region, add its local X and Y. A crop at (120, 80) with a target at (10, 20) yields (130, 100) on that screen.
- If the viewer scaled the image, undo its resize and padding first. Applying the OS scale again moves the pointer off target. Re-enumerate after a layout change. Keyboard input still follows focus.

For example, inspect a chosen screen in PowerShell. Use the ID from the display list and set the target from the original image before acting.

```powershell
$shot = cyberhand use --display $displayId screenshot | ConvertFrom-Json
if ($shot.status -ne "ok") { throw $shot.message }
$shot | Select-Object path, width, height, origin, session
```

```powershell
cyberhand use --session $shot.session --display $displayId move $x $y
```

## Pick a gesture

| Action arguments | Meaning |
| --- | --- |
| `click X Y [BUTTON]`, `double X Y [BUTTON]`, `drag X Y X2 Y2 [BUTTON]` | Use `left` by default, or `middle` or `right` |
| `scroll 0 3 --at X Y` | Move to the target and scroll down three steps. Positive horizontal values scroll right |
| `press ctrl+l`, `text "March report"`, `wait 150` | Send a chord, type literal text or wait in milliseconds |
| `stroke --duration-ms 600 100 100 250 100 250 250 100 100` | Hold through one continuous path, then release |

Append `--modifiers ctrl+shift` to click, double, drag, stroke or scroll for that gesture. Hold a press for 1 to 60000 ms or a click for 4 to 60000 ms with `--duration-ms`. A stroke accepts 2 to 2048 points with equal time per segment, at least 4 ms each and up to 60000 ms total. Use a separate stroke for each pen lift. Verify the actual drawing since applications can merge fast events.

## Use native controls

Take a snapshot of the selected window. Narrow it with `find` and at least one of `--name`, `--role` and `--focused`. In PowerShell, set `$windowId` from `data.windows` before running this lookup.

```powershell
$scope = @("use", "--input", "accessibility", "--window-id", $windowId)
$tree = cyberhand @scope find --name "Quantity" | ConvertFrom-Json
if ($tree.status -eq "ok" -and $tree.data.nodes.Count -eq 1 -and $tree.data.nodes[0].ref_id) {
    cyberhand @scope --session $tree.session read $tree.data.nodes[0].ref_id
}
```

Use the complete `ref_id` from `data.nodes` in the same task. Each successful `snapshot` or `find` replaces its preceding references, even on zero matches. `read REF` refreshes `data.node` while preserving the batch. Check `truncated` and `value_truncated` before drawing conclusions.

Use `click`, `select`, `check`, `uncheck`, `toggle`, `expand`, `collapse`, `scroll-to` or `set-value REF TEXT` as supported. Scroll a control with `scroll REF down 3`. `focus REF` needs a foreground window and exclusive input. Recheck control state after mutation. If a control disappears, refresh the snapshot before choosing another target.

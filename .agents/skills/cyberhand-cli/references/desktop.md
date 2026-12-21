# Direct control

Run `cyberhand use [options] ACTION` once per action. Read `status` and `data` from the result.

On Wayland, start with `list-displays`. Select the intended full monitor if the desktop prompts for access. GNOME and KDE use the desktop portal. wlroots compositors may expose capture and virtual input directly. The system pointer is shared, even with `cursor: false`. Check keyboard focus before typing. Use `scroll DX DY --at X Y` if pointer position is unavailable.

## Observe

```sh
cyberhand use list-displays
cyberhand use pointer
cyberhand use --input accessibility list-windows
```

Read `data.displays`, `data.at` or `data.windows`. The first two queries leave the current task unchanged.

```sh
cyberhand use screenshot
cyberhand use screenshot --region 120 80 640 360 --output review.jpg
cyberhand use screenshot --base64
```

Open the returned JPEG `path`. The default is a unique temporary file. `--output` takes a new filename. `--base64` returns `jpeg_base64` in memory.

Full screenshots default to the primary display. Pointer actions use desktop pixels. Add the image's `origin` to the target in the original `width` and `height`. With `--display ID`, use local pixels and add only the region offset for crops. Repeat the display flag on each call. Keyboard input follows focus.

## Act

Append one action to `cyberhand use --session UUID`. Use the screenshot's `session` and observed positions.

| Action | Arguments |
| --- | --- |
| Move, click or double-click | `move 120 80`, `click 120 80 right`, `double 120 80` |
| Drag or draw one stroke | `drag 10 10 90 90`, `stroke --duration-ms 600 10 10 90 90 10 90` |
| Scroll right and down | `scroll 1 3 --at 120 80` |
| Press, type or wait | `press ctrl+l`, `text "March report"`, `wait 150` |

Use `left` (default), `right` or `middle` after click, double or drag. For stroke use `--button` before the points. Append `--duration-ms 400` to hold a press or click. Append `--modifiers ctrl+shift` to click, double, drag, stroke or scroll.

## Address controls

```sh
cyberhand use --input accessibility --window-id ID find --name "Quantity"
cyberhand use --input accessibility --window-id ID --session UUID read REF
```

Select a window by `--window-id` or `--app`. Use `snapshot` for the tree or `find` with `--name`, `--role` or `--focused`. Use `ref_id` from `data.nodes` in the same session until the next snapshot or find.

Follow `focus`, `click`, `select`, `check`, `uncheck`, `toggle`, `expand`, `collapse` or `scroll-to` with `REF`. Use `set-value REF TEXT` or `scroll REF down 3` for values and scrolling. Independent windows can run concurrently. Focus and physical input are exclusive.

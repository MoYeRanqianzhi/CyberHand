# CyberHand computer use C ABI

This package builds a native desktop library and ships a [C header](include/cyberhand.h). It embeds the Rust computer-use engine in the host process. No CLI, model, resident service, Python runtime or network endpoint is required. The native desktop session and permissions required by the [Rust library](https://github.com/MoYeRanqianzhi/CyberHand/tree/main/crates/computer-use) still apply.

## Build

Use Rust 1.95 or newer, CMake, a C compiler and NASM on x86. Build from the repository root so target-specific native linker settings apply. The library has its own Cargo manifest and lockfile. It is distributed separately from the registry packages.

```sh
cargo build --manifest-path crates/computer-use-ffi/Cargo.toml --target-dir target --release --locked
python -B crates/computer-use-ffi/bundle.py target/release target/desktop-abi1.zip
```

- On macOS 14 or later, link `target/release/libcyberhand_computer_use.dylib` for the host architecture. The install name uses `@rpath`. A host that displays cursors or annotations needs a running AppKit main loop. Call the blocking API from a worker and keep each handle on its creating thread. System privacy permissions apply to the host.
- Linux x86-64 hosts link `target/release/libcyberhand_computer_use.so`.
- Windows x64 hosts load `target/release/cyberhand_computer_use.dll`. MSVC links the corresponding `.dll.lib` import library.

Copy the matching library, header and license notices together. The [C example](examples/capture.c) reads a screenshot and two raw frames. Give it a writable absolute state directory. The [Python example](examples/capture.py) uses the standard library and a temporary state directory.

The optional bundle command checks the ABI, exported symbols, system imports and archive integrity. Run it on a trusted local build with Xcode Command Line Tools on macOS, LLVM tools on Windows or binutils on Linux. Choose a new archive path. From the extracted directory, use `-Iinclude`, `examples/capture.c` and `-L.` on Linux or `/Iinclude`, `examples/capture.c` and the local import library on Windows. Keep the example executable next to the library. For Python, pass the library path to `examples/capture.py`.

```sh
cc -std=c11 -Icrates/computer-use-ffi/include crates/computer-use-ffi/examples/capture.c -Ltarget/release -lcyberhand_computer_use -Wl,-rpath,'$ORIGIN' -o target/release/capture
target/release/capture "$HOME/.cyberhand"
python3 crates/computer-use-ffi/examples/capture.py target/release/libcyberhand_computer_use.so
```

On macOS the host can locate a sibling dylib through its own run path.

```sh
cc -std=c11 -Icrates/computer-use-ffi/include crates/computer-use-ffi/examples/capture.c -Ltarget/release -lcyberhand_computer_use -Wl,-rpath,@executable_path -o target/release/capture
target/release/capture "$HOME/.cyberhand"
python3 crates/computer-use-ffi/examples/capture.py target/release/libcyberhand_computer_use.dylib
```

```powershell
cl /nologo /std:c11 /MT /Icrates/computer-use-ffi/include crates/computer-use-ffi/examples/capture.c target/release/cyberhand_computer_use.dll.lib /Fe:target/release/capture.exe
target/release/capture.exe "$HOME/.cyberhand"
python crates/computer-use-ffi/examples/capture.py target/release/cyberhand_computer_use.dll
```

## Calls and lifetimes

1. Compare `ch_abi_version()` with `CH_ABI_VERSION` before calling any other function. Open one controller per worker with `ch_open`. Use it from the same thread for successive blocking calls, outside a running async executor. Different controllers share the system input lease. The owner thread must close its own controller and streams.
2. Call `ch_execute` with a counted UTF-8 JSON request, at most 1 MiB. The result contains separately borrowed JSON metadata and optional JPEG bytes. A result remains valid after controller destruction. Release every result, including errors, with `ch_result_free`. Copy borrowed data before releasing its owner.
3. To allow cancellation, supply a signal from `ch_cancel_new`. Another thread can call `ch_cancel` while a hold or drag is in progress. This signal remains set. Wait for the request to return before freeing the signal or controller. Releasing input and closing the cursor are part of interruption handling.
4. `CH_STOPPED` means the user's stop gesture fired. Discard queued actions and wait for explicit user direction. `CH_CANCELLED` means the host cancelled. Check `cleanup_errors` and observe current state before any retry. Already delivered input cannot be undone. A synchronous OS call can finish before cancellation is observed. `CH_ERROR` includes a JSON error for functions returning a receipt. Treat `CH_PANIC` as fatal to the affected handle.
5. For repeated observation, use `ch_capture_open` with a null, zero-length request for the primary display or a selection such as `{"display":"…","region":{"at":[-120,40],"size":[100,50]}}`. Regions here are **absolute** desktop pixels. Each `ch_capture_next` borrows the native top-down BGRA buffer until the next read or close. Ignore the fourth byte. Reopen the stream after a display change. A stream reads the desktop directly, so visible overlays can be included.

## Requests

The envelope contains a required `action` and optional `options`. A typed action selects its input backend. Examples follow.

```json
{"action":{"kind":"list-displays"}}
{"action":{"kind":"pointer"}}
{"action":{"kind":"screenshot"},"options":{"no_cursor":true}}
{"action":{"kind":"screenshot-region","action":{"at":[0,0],"size":[320,200]}}}
{"action":{"kind":"annotate","action":[{"type":"arrow","points":[[40,60],[240,120]],"layer":"guide"}]}}
{"action":{"kind":"annotate","action":[{"type":"copy","layer":"guide","to_layer":"draft","delta":[0,100]}]},"options":{"session":"TASK_UUID"}}
{"action":{"kind":"annotate","action":[{"type":"undo"}]},"options":{"session":"TASK_UUID"}}
{"action":{"kind":"coordinate","action":{"type":"click","at":[200,140]}},"options":{"display":"DISPLAY_ID","smooth_pointer":true}}
{"action":{"kind":"list-windows"}}
{"action":{"kind":"snapshot"},"options":{"window_id":"WINDOW_ID"}}
{"action":{"kind":"accessibility","action":{"type":"find","role":"checkbox","name":"Remember"}},"options":{"window_id":"WINDOW_ID"}}
{"action":{"kind":"accessibility","action":{"type":"read","ref":"CONTROL_REF"}},"options":{"session":"TASK_UUID","window_id":"WINDOW_ID"}}
```

Use the exact IDs from results. With no task selector the core uses `CYBERHAND_SESSION` if present and otherwise starts a new task. Set `options.session` to a task UUID to reuse it, or `options.resume` to true to restore the current caller's most recent task. Pointer and display queries create no history. A new tree or find operation replaces earlier control references. UTF-8 state directories contain task metadata and history. Screenshots stay in memory.

Set `options.smooth_pointer` to true for eased motion before a coordinate gesture, false for instant targeting, or omit it to inherit `cursor.smooth` (off by default). Intermediate positions can trigger hover. Explicit stroke timing stays unchanged.

Keep the controller alive to keep its click-through annotations. Reuse the returned `session` for edits. `list` returns layer names and stroke IDs. To move or copy, select by `id`, `ids` or `layer` and supply `delta`. For `image` pass one top-left point, a Base64 PNG or JPEG in `data` and an optional `scale`. The entire UTF-8 envelope must fit the 1 MiB ABI limit. See [the annotation schema](https://github.com/MoYeRanqianzhi/CyberHand/blob/main/crates/computer-use/src/annotation/mod.rs) for all edit types.

A safety stop saves untimed marks in the controller. Wait for explicit user input before issuing `restore`. Closing the controller releases all drawings. Native Wayland requires layer-shell and explicit stop controls. A separate raw frame reader has no controller association.

Supported options include `display`, `no_cursor`, `cursor_detail`, `cursor_color`, `app` and `window_id`. For coordinate actions and JPEG regions, a display selector makes coordinates local to that output. Without it, signed coordinates address the virtual desktop. A crop must fit one output. In the [core source](https://github.com/MoYeRanqianzhi/CyberHand/tree/main/crates/computer-use/src), see `command.rs`, `desktop/mod.rs` and `access.rs` for the full request, gesture and accessibility schemas.

## Verification

Run `python -B tests/ffi.py PATH_TO_LIBRARY` from the repository root. It compiles a host outside the checkout, compares exports with the header, checks imports and launches C and Python hosts with an empty PATH. On Windows the measurement harness uses psutil and LLVM tools. On an isolated Xvfb desktop with a session bus, GTK and AT-SPI, add `--xvfb` for input injection, cancellation, a simulated stop gesture and a live checkbox. Never use that option on your regular desktop.

Build the native Rust baseline with the same Cargo command plus `--example rust_capture`. Pass the resulting executable with `--rust` to compare controller creation, first capture, 60 subsequent JPEGs including task I/O and 119 borrowed frames. Python includes JSON handling and the JPEG copy. On a private 1600×900 Xvfb display without a window manager, add `--xvfb --dual` with Pillow installed to check pixel values on two outputs. Window managers may reposition the test markers.

This build has a separate lockfile. When the core version or its dependency tree changes, update this lockfile too and rerun the two builds with `--locked`.

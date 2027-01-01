# CyberHand video tutorials

[简体中文](README.md)&emsp;**English**&emsp;[Back to CyberHand](https://github.com/MoYeRanqianzhi/CyberHand/blob/main/README.en.md)

## [Lesson 01 · Install and connect](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01)

<a href="https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-1080p.mp4"><img src="docs/tutorial-01-en.jpg" width="480" alt="CyberHand Lesson 01, Install and connect, English 1080p MP4"></a>

In this 20-minute lesson, install CyberHand, connect a model and get your first reply. Choose an installation method, then jump to your provider using the 28 chapter markers.

| Language | Duration | Direct MP4 links |
| --- | --- | --- |
| English | 19:29 | [1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-1080p.mp4) · [4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-2160p.mp4) |
| 中国话 | 19:49 | [1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-1080p.mp4) · [4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-2160p.mp4) |

Each video includes captions and chapter markers. To stream it, paste the MP4 link into your player's “Open Network Stream” dialog. [Chapter times and build instructions](docs/tutorial-video.en.md)

## CyberHand

[![npm version](https://img.shields.io/npm/v/cyberhand?logo=npm&logoColor=white&color=cb3837)](https://www.npmjs.com/package/cyberhand)
[![crates.io](https://img.shields.io/crates/v/cyberhand?logo=rust&logoColor=white&color=b4532a)](https://crates.io/crates/cyberhand)
[![CI](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml)
[![Rust 1.99.1+](https://img.shields.io/badge/Rust-1.99.1%2B-b4532a?logo=rust&logoColor=white)](docs/install.md#从源码构建)
[![MIT license](https://img.shields.io/badge/license-MIT-16846c)](LICENSE)

> The hand is the tool of tools.
> — Aristotle, *De Anima*

**CyberHand aims for the desktop experience of OpenAI Skydive. Its architecture is closer to that of coding harnesses like Pi.**

You can ask CyberHand to operate your computer by voice or text, or give it a coding task to handle from start to finish. The CLI (`ch agent`) and desktop overlay (`chh`) share one agent loop. The model chooses which file, shell, browser and desktop tools to use for each task.

For a UI bug, the built-in agent can reproduce the user's steps in the app or browser, trace the problem through the codebase, edit multiple files, build the project, run tests and return to the UI to verify the fix.

You can also give Codex, Claude Code and other agents access to CyberHand through the CLI or MCP, or embed the same Rust desktop engine in Rust, C and Python programs.

[Install](#install-and-try-it)&emsp;[Highlights](#why-cyberhand)&emsp;[In action](#in-action)&emsp;[Four ways to use it](#one-core-four-ways)&emsp;[Performance](#performance-at-a-glance)&emsp;[Documentation](#documentation)

<p align="center">
  <img src="docs/harness-input.jpg" width="480" alt="CyberHand Harness text input: a prompt with two images and a document attached, thumbnails along the bottom edge of the overlay">
  <img src="docs/harness-voice.jpg" width="330" alt="CyberHand Harness voice input: recording time and a live waveform, with buttons to send or switch to the keyboard">
</p>

## Why CyberHand

- **Autonomous coding**　The main agent can delegate investigation, implementation and testing to subagents, run long shell commands in the background, and act on the results. Context compaction and resumable sessions let it pick up longer tasks. Skills and MCP connect it to your project's workflows. [Built-in agent guide](docs/agent-and-exec.md#内置-agent)
- **One file, nothing else to install**　Screen capture (GDI and DXGI on Windows, ScreenCaptureKit on macOS, MIT-SHM on X11, PipeWire and wlroots protocols on Wayland), input injection, UI Automation, macOS Accessibility and AT-SPI are all implemented in CyberHand itself, and libjpeg-turbo with its NASM SIMD code, OpenH264 and SQLite are compiled in. Each program runs on its own, with no desktop automation tools, FFmpeg or extra codec libraries to install. CI checks every executable's dynamic dependencies and launches the CLI alone on an empty `PATH`.
- **Milliseconds at work, near silence at rest**　When idle, CyberHand runs purely on system events: it neither captures the screen nor polls the pointer. When it acts, a persistent connection brings a full 2560×1600 Windows screenshot, JPEG encoding and file write included, down to a median of 20.38 ms. A 1280×800 X11 capture takes 1.30 ms, and a Windows pointer query 0.08 ms. Large frames are cut into 16-row bands and encoded on several threads.
- **Measured down to the instruction**　Knuth warned that premature optimization is the root of all evil, then added: "Yet we should not pass up our opportunities in that critical 3%." Screen capture sits squarely in that 3%. So that unchanged JPEG bands can skip re-encoding, we gave the pixel check an AVX2 path, then pitted hand-written assembly against Rust intrinsics frame by frame across 15 scenarios and 19,800 frames. The assembly never won consistently, so the Rust version stayed, and we keep trying assembly on the hot paths. The [full report](docs/jpeg-avx2.md) records every number.
- **Many hands make light work**　Coordinate input drives the real keyboard and mouse, with modifier combinations, long presses and continuous strokes of up to 2,048 points. Accessibility input talks straight to Windows UI Automation, macOS Accessibility and Linux AT-SPI, acting on controls by what they are rather than where they sit, without taking the mouse or falling back to coordinate clicks. Several tasks can work on unrelated controls at once, each marked by a cursor in its own color, while coordinate tasks share a single input lock and take turns.
- **Annotations that stay out of the way**　Arrows, highlights, spotlights, numbered badges, a laser pointer and scalable image pins draw on top of any application. They never steal focus or move the pointer, and clicks pass straight through to the controls beneath. Each session keeps its own layers, undo history and stash.
- **A stop button you can always reach**　On Windows, macOS and X11, press Esc twice within 400 ms. CyberHand tries to release every key and mouse button it holds, takes down its annotations and hands control back to you. It ignores only the keystrokes it sends itself, so remote control, accessibility keyboards and other software can stop it too. On Wayland, stop sharing in the system portal; an embedding host can cancel from another thread at any time.
- **A desktop assistant one keystroke away**　Press Option+X on Mac or Alt+X on Windows and X11 to open Harness. Give the built-in agent a task by text, voice, attachments, selected text or a screen snip. Harness can read replies aloud, learn your voice from a short sample, wake on a phrase through a wake-word service you provide, and, with Qwen realtime models, hold full-duplex voice calls (`/duplex`) and share the main screen live (`/live`).

## In action

<p align="center">
  <img src="docs/paint-demo.png" width="49%" alt="Sunset by the Lake: painted stroke by stroke in a paint program by an agent using cyberhand use">
  <img src="docs/annotations.jpg" width="49%" alt="Sunset by the Lake redrawn with 186 click-through on-screen annotations, with numbers and arrows">
</p>

- **Painting inside an app**　On the left, an agent used nothing but `cyberhand use` to inspect the canvas, pick colors and switch brushes, building *Sunset by the Lake* stroke by stroke in a paint program with clicks, drags and continuous `stroke` gestures. The image is cropped from a real canvas screenshot.
- **Painting over the desktop**　On the right is a real screenshot of an isolated desktop. No paint program was opened and the left image was never loaded: the mountains, sailboat, lake, text, numbers and arrows take just 186 on-screen annotations, with the numbers and arrows pointing out the mainsail and its reflection. Run the first line below from the repository root to redraw the scene in the top-left corner of your screen, and the second to clear it.

```sh
python tests/annotations.py --emit | cyberhand use annotate batch -
cyberhand use --continue annotate clear
```

<p align="center">
  <img src="docs/cursors.png" width="560" alt="Black coordinate cursors on light and dark backgrounds, and blue, green and orange accessibility cursors">
</p>

<p align="center"><sub>Every task gets its own labeled cursor. The black coordinate cursor follows the real pointer and is left out of screenshots; the blue, green and orange accessibility cursors point at the controls their tasks are working on, side by side.</sub></p>

## One core, four ways

| Mode | Entry point | What it is for | Guide |
| --- | --- | --- | --- |
| **CLI and MCP** | `ch use`, `ch browser`, `ch run`, `ch mcp` | External agents can control the desktop and browser without configuring a model. In JavaScript, `tools.computer_exec` can delegate a step to a configured execution model. MCP returns screenshots to the current conversation. Browser tools require explicit opt-in for MCP | [Desktop control and annotations](docs/desktop-control.md)　[Browser](docs/browser.md)　[Scripts](docs/run.md) |
| **Harness desktop overlay** | `cyberhand-harness` (`chh`) | Press Alt+X to attach files, selections and screen snips. The main agent can coordinate subagents through dynamic workflows. Follow results on cards and a timeline, or talk with voice wake and full-duplex calls | [Harness guide](docs/harness.md) |
| **Built-in agent and delegation** | `ch agent`, `ch exec` | `agent` plans the work, edits code, runs tests and checks the result. `exec` hands a screen task to an executor model, which can take screenshots on demand, receive a stream of JPEG frames, or watch H.264 video at a target 15 FPS over Skydive | [Built-in agent and delegation](docs/agent-and-exec.md) |
| **In-process embedding** | Rust crate, C ABI | Use the desktop from inside your own process and borrow raw BGRA frames, with no CLI, background service or model | [Rust library](crates/computer-use/README.md)&emsp;[C and Python](crates/computer-use-ffi/README.md) |

> [!TIP]
> To build your own agent loop or talk to models directly, [`cyberhand-agent-core`](crates/agent-core/src/lib.rs), `cyberhand-config` and `cyberhand-model-api` can also be embedded on their own. See [building your own agent loop](docs/agent-and-exec.md#自建-agent-循环).

## Install and try it

Follow [Lesson 01 · Install and connect](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01) from the beginning or use the [chapter times](docs/tutorial-video.en.md) to skip to your provider.

### Let an agent install it

Send this line to an agent that can read web pages and run local commands. It will install or update CyberHand for you and check your `PATH` and short commands.

```text
Read https://raw.githubusercontent.com/MoYeRanqianzhi/CyberHand/main/.agents/skills/cyberhand-install/SKILL.md and install or update CyberHand for me.
```

### Install by hand

npm installs the CLI (`ch`) and Harness (`chh`) in one step. The installer checks the system and CPU and downloads only the matching native programs, which run without Node.js.

```sh
npm i -g --include=optional --allow-scripts=cyberhand cyberhand
```

<details>
<summary>Install individual components with macOS, Linux or Windows scripts, npm or Cargo</summary>

The scripts and npm install the latest release. Cargo passes over pre-releases unless told otherwise, so its examples name the version. To use a script, [download it](docs/install.md#直接安装) first. Before installing with Cargo, [set up static linking](docs/install.md#npm-与-cargo), and afterwards run `cyberhand install-aliases` once to create the short commands.

| Component | Cargo and npm package | Commands | Short commands |
| --- | --- | --- | --- |
| CLI and Harness | `cyberhand` | `cyberhand`, `cyberhand-harness` | `ch`, `chh` |
| CLI only | `cyberhand-cli` | `cyberhand` | `ch` |
| Harness only | `cyberhand-harness` | `cyberhand-harness` | `chh` |

| Method | CLI only | Harness only | Both |
| --- | --- | --- | --- |
| macOS 14+ | `sh install.sh cli` | `sh install.sh harness` | `sh install.sh both` |
| Linux x86-64 | `sh install.sh cli` | `sh install.sh harness` | `sh install.sh both` |
| Windows x64 | `.\install.ps1 cli -Dir "$HOME\.local\bin"` | `.\install.ps1 harness -Dir "$HOME\.local\bin"` | `.\install.ps1 both -Dir "$HOME\.local\bin"` |
| npm | `npm i -g --include=optional --allow-scripts=cyberhand-cli cyberhand-cli` | `npm i -g --include=optional --allow-scripts=cyberhand-harness cyberhand-harness` | `npm i -g --include=optional --allow-scripts=cyberhand cyberhand` |
| Cargo | `cargo install --locked --version 0.1.0-alpha.20 cyberhand-cli` | `cargo install --locked --version 0.1.0-alpha.20 cyberhand-harness` | `cargo install --locked --version 0.1.0-alpha.20 cyberhand` |

On macOS and Linux the short commands are relative symlinks. On Windows they are small forwarding files that work from PowerShell, cmd and Git Bash without Python. Add the install directory to `PATH`, then check with `ch --version` or `chh --version`.

</details>

**macOS 14 or later**　Apple Silicon and Intel builds appear on the [release page](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest) as each passes its checks. If your build is pending, choose an earlier release with `--version TAG` or `PACKAGE@VERSION` on npm. Harness requires [Screen Recording permission](docs/install.md#macos-权限) at startup. After granting access, reopen Harness and press **Option+X** to show the input bar. Accessibility, input monitoring and microphone access depend on the features you use.

### Try it in thirty seconds

```sh
ch use screenshot         # capture the desktop; prints the image path and pixel size, no model needed
ch run "return (await tools.computer_use({observe:'pointer'})).data.at"  # return the pointer position
chh providers             # add a provider and model, then choose Use model for Harness
chh                       # start Harness and press Alt+X to hand it a task
ch skill install both     # optional: install the bundled agent skills offline into ~/.agents/skills
```

The catalog starts empty. In a running Harness, type `/providers` to open [model settings](docs/harness.md#渠道与模型). To edit models, credentials and shortcuts by hand, see the [configuration reference](docs/configuration.md).

To try a coding task, run this from your project root. Replace `provider/model` with a model from `ch models` that supports tool calls and adapt the task to your project. Each session has its own workspace, so `$PWD` gives the agent the project's absolute path. File tools and the shell use your account's permissions by default.

```sh
ch agent --model provider/model "The project is in $PWD. Reproduce the loss of saved settings on restart, fix the bug, add a regression test, and restart the app to verify the fix."
```

### x86-64 levels

These levels apply to Linux and Windows. The install scripts and the npm entry packages check both the processor's instructions and the operating system's support for saving register state, then pick the highest level the machine can run. Each component downloads the build for that level only.

| Level | Main requirements (cumulative) | Example Linux CLI file |
| --- | --- | --- |
| v1 | The x86-64 baseline. Windows x64 also requires SSE3, CX16 and LAHF/SAHF | `cyberhand-linux-x64` |
| v2 | SSE3, SSSE3, SSE4.1/4.2, POPCNT, CX16, LAHF/SAHF | `cyberhand-linux-x64-v2` |
| v3 | AVX, AVX2, FMA, F16C, BMI1/2, LZCNT, MOVBE, XSAVE, OSXSAVE | `cyberhand-linux-x64-v3` |
| v4 | AVX-512 F, BW, CD, DQ, VL | `cyberhand-linux-x64-v4` |

To pin a level, pass `--cpu v3` or `-Cpu v3`; the installer stops if the machine cannot run it. To copy the programs between machines on the same platform, choose `v1` to skip detection. Real-world speed at each level depends on the processor and the workload. For offline installs and manual verification, see the [installation guide](docs/install.md#离线与手动安装).

## Performance at a glance

All figures come from release builds. Each cell gives the P50 and P95 times in milliseconds.

| Scenario | New process per call | Resident service and persistent connection |
| --- | ---: | ---: |
| Windows, 2560×1600 full-screen capture | 111.10 / 125.83 | **20.38 / 47.18** |
| Windows, 320×200 region capture | 83.49 / 93.39 | **11.89 / 24.19** |
| Windows, pointer query | 43.99 / 46.47 | **0.08 / 0.21** |
| Linux X11, 1280×800 full-screen capture | 7.17 / 12.90 | **1.30 / 2.29** |
| Linux X11, pointer query | 1.59 / 1.98 | **0.19 / 0.23** |
| Linux Wayland, display enumeration | 1.43 / 1.62 | **0.07 / 0.32** |

Capture times include JPEG encoding and writing the file. For a 4K (3840×2160) frame, banded parallel encoding cuts the median JPEG encoding time from 16.37–21.95 ms on a single thread to 2.66–7.73 ms, fastest for a still document and slowest when the whole frame changes. In the idle periods that followed a cursor stress test, neither platform showed any growth in the service's CPU time, and after disconnecting its working set stood at 14.64 MiB on Windows and 10.02 MiB on Linux. On Windows, the process that captures large frames exits after 500 ms of idleness, so the system can reclaim desktop mappings and graphics driver resources.

The main test machine has a Core i7-13650HX. Windows ran on its physical desktop, a 2560×1600 primary display plus a 2560×1440 secondary display; Linux ran on a 1280×800 Xvfb in WSL 2 on the same machine. The Wayland figures come from a 1280×800 headless Sway 1.12 output on a Core i7-14650HX. Resolution and screen content differ between platforms, so compare calling modes within a platform rather than across them. Full test conditions, the MCP screenshot comparison, the built-in agent's local overhead and the commands to reproduce every figure are in the [benchmarks and testing guide](docs/benchmarks.md).

## Documentation

The guides below are written in Simplified Chinese, except the C ABI guide, which is in English.

| Guide | What it covers |
| --- | --- |
| [Installation, building and Wayland](docs/install.md) | Install scripts and offline verification, npm and Cargo, agent skills, building from source, Wayland authorization, CI and releases |
| [Configuration reference](docs/configuration.md) | What each file under `~/.cyberhand/` does, every field of `config.json`, `models.json`, `auth.json` and `app.json`, environment variables and how models are chosen |
| [Desktop control and annotations](docs/desktop-control.md) | One-shot and resident modes, `use connect` persistent connections, screenshots and MCP, annotations, multi-monitor coordinates, coordinate and accessibility input, agent cursors and safe stopping |
| [Scripts and dynamic workflows](docs/run.md) | `ch run`, desktop batches, programmatic tool calling in Harness, subagent scheduling, workflow handles and cancellation |
| [Harness desktop overlay](docs/harness.md) | The overlay and its commands, controlling it from `chh`, attachments and cards, shortcuts and appearance, voice input, spoken replies and voice wake, Qwen realtime calls |
| [Built-in agent and delegation](docs/agent-and-exec.md) | Handing off with `exec`, observation modes and task memory, the `agent` permissions, tools, subagents and sessions, and data boundaries |
| [Benchmarks and testing](docs/benchmarks.md) | Measurements on each platform, commands to reproduce them, automated and hands-on tests |
| [AVX2 for JPEG cache checks](docs/jpeg-avx2.md) | Frame-by-frame comparison of hand-written AVX2 assembly and Rust intrinsics, with the scripts to rerun it |
| [Rust embedding library](crates/computer-use/README.md) | In-process calls, annotations, continuous strokes, raw frame capture and self-hosted IPC |
| [C ABI and Python embedding](crates/computer-use-ffi/README.md) | Building the shared library, threads and lifetimes, the JSON request format, C and Python examples |

## Contributing

Issues and pull requests are welcome, and so is help from AI, provided a person asked for the change, reviewed or tested the result and takes responsibility for it. Any use of a language model, however small, must be disclosed in the pull request along with the model and the agent tool used. Only purely human-written code is exempt, and AI-written code that is not disclosed will be rejected. We do not accept contributions from fully automated agents that scan repositories and submit changes in bulk. The [contributor guide](docs/CONTRIBUTING.md), in Chinese, covers the development setup, tests, commit conventions and the release process.

## License

The code uses the [MIT license](LICENSE). The tutorial's AI-generated Manbo narration is shared under CC BY-NC-SA 4.0 and the fonts under SIL OFL 1.1. See [credits and reuse](docs/tutorial-video.en.md#credits-and-reuse).

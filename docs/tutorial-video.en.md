# Lesson 01 · Install and connect

[中国话](tutorial-video.md) · [Installation](install.md) · [Configuration](configuration.md) · [Floating window](harness.md)

[Lesson 01](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01) · [English MP4 1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-1080p.mp4) · [English MP4 4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-2160p.mp4)

The English edition runs about 19 minutes 29 seconds. The Chinese edition runs about 19 minutes 49 seconds. Both videos include captions and 28 chapter markers. The table below lists the start time of each provider walkthrough in both editions.

## Follow along

1. **Choose one installation method.** Send the first prompt and skill link to an agent that can read pages and run commands. Ask it to install CyberHand or guide you step by step. To install it yourself, start with npm. The next two chapters cover the official scripts. Check the address and run the one-line command, or download and inspect the script first. After either script, set up your path. To compile from source, skip to Cargo.
2. **Check the two programs.** In a new terminal run `ch --version` and `chh --version`. Check both program names and matching versions. The number `1.1.4514` on screen is an example. Use `ch` for the command line. Run `chh` to open the floating window.
3. **Use the tray.** Click the icon to show the input box. On Windows, right-click and choose Settings to change shortcuts or select a microphone. To open setup choose Model, then Manage providers and models. Typing `/providers` in the floating window opens the same page.
4. **Choose a provider.** Start with the full OpenAI walkthrough, then jump to your own provider. Select inputs to match that endpoint, region and plan. Main models need text input, text output and tools. Save the provider, add and save the model, then select Use model. **OpenCode Go requires `x-opencode-session` in Session header.** Enter only the name. CyberHand supplies the value.
5. **Prefer an editor?** Back up your settings in `~/.cyberhand/`. Merge your provider and model from the notes. Keep credentials in `auth.json` or an environment variable. Set the terminal default in `config.json` and optionally override it in `app.json` for the window. Check with `ch models`. When the app is idle, reload from the tray or type `/reload`.
6. **Get your first reply.** In the floating window, send `Call show alone with the text Connected.` The Connected card completes the lesson. Ask CyberHand to teach you the next step using its built-in skill.

For Cargo, install Rust and the build tools first. Copy the release version, drop its initial `v` and keep any prerelease suffix. In a fresh terminal, run only the setup block for your system. Enter the version when prompted, then paste the build command in the same terminal. After it succeeds, run `cyberhand install-aliases` before checking `ch` and `chh`.

| Chapter | English | 中国话 |
| --- | --- | --- |
| Ask an agent to install it | 00:00 | 00:00 |
| Install with npm | 00:46 | 00:43 |
| One-command installation | 01:38 | 01:38 |
| Review the script before installing | 02:07 | 02:06 |
| Set up your path | 02:37 | 02:36 |
| Build and install with Cargo | 03:02 | 03:05 |
| Check the install and launch | 04:19 | 04:19 |
| Use the system tray | 05:10 | 05:06 |
| Connect a model | 05:44 | 05:38 |
| OpenAI walkthrough | 06:30 | 06:27 |
| Anthropic and Claude | 08:02 | 07:58 |
| Third-party gateways and OpenRouter | 08:34 | 08:33 |
| DeepSeek | 09:13 | 09:14 |
| Alibaba Cloud Model Studio API | 09:40 | 09:43 |
| Qwen subscriptions | 10:16 | 10:21 |
| QwenCloud Token Plan | 10:53 | 10:59 |
| Model Studio Token Plan | 11:18 | 11:27 |
| Model Studio Coding Plan | 11:47 | 11:56 |
| MiniMax | 12:14 | 12:21 |
| GLM and Z.ai | 12:45 | 12:49 |
| Kimi and Moonshot | 13:17 | 13:22 |
| Xiaomi MiMo | 13:46 | 13:49 |
| OpenCode Go and the session header | 14:14 | 14:20 |
| Ollama subscriptions and cloud models | 15:04 | 15:11 |
| Run a local model with Ollama | 15:56 | 16:07 |
| Edit the configuration files | 16:51 | 17:04 |
| Send your first message | 18:05 | 18:19 |
| Fix a connection problem | 18:42 | 18:59 |

## Optional local player

After building the lesson below, open `tutorial/release/index-en.html` for the interactive controls. The MP4 files also play on their own.

Search for a provider, model or step. Expand the transcript to replay a sentence. Switching languages preserves the step and playback speed. The two recordings of `ch` and `chh` also align letter by letter. The input checkboxes follow matching actions across both cuts. Expand the JSON example in any provider chapter to copy its `models.json`. Choose “See file setup” from a provider chapter to load matching sample files for that provider, or select one in the file chapter. The film and the printable guide use DeepSeek. With the movie focused, use Space to pause, the arrow keys to move five seconds, `M` to mute and `F` for full screen. Append `#npm`, `#auto`, `#scripts`, `#cargo`, `#tray`, `#go`, `#local`, `#files` or `#first` to the player filename to open a specific chapter.

## Build in a fresh checkout

Use [uv](https://docs.astral.sh/uv/) and Python 3.12. Run the commands at the repository root. The first dependency sync needs network access. Once the wheels are cached, add `--offline` to the uv command. Rendering and voice synthesis have separate lockfiles and environments under `tutorial/.venv/` and `tutorial/voice/.venv/`.

```sh
uv run --project tutorial --frozen python tutorial/build.py
```

The default CPU build uses Skia and PyAV. It writes two 1080p MP4s, the materials, both ZIPs and `SHA256SUMS` under `tutorial/release/`. Each edition's `-description.txt` includes chapter times, the installation prompt, both one-command installers, the first message and narration credits for publication. The checkout includes the approved voice recordings and native interface surfaces. Rebuilding the movies requires no voice model, Rust, Node.js, CyberHand installation, desktop session, system fonts or provider account.

For a machine with NVIDIA NVENC and a working desktop OpenGL driver, the following also produces independent 4K files. The portable download contains both HD movies. The local player offers both resolutions when all four movies are available.

```sh
uv run --project tutorial --frozen --extra gpu python tutorial/build.py --gpu --with-4k
```

The single-file 4K downloads on GitHub use OpenGL to draw each frame from the original artwork and libx264 to encode it. Run these commands for Chinese and English. Once both HD movies are in place, use `--package-only` below to refresh the player and checksums.

```sh
uv run --project tutorial --frozen --extra gpu python tutorial/film.py --lang zh --width 3840 --gpu --encoder libx264
uv run --project tutorial --frozen --extra gpu python tutorial/film.py --lang en --width 3840 --gpu --encoder libx264
```

| Goal | Command |
| --- | --- |
| Generate only captions, notes and the offline page | `uv run --project tutorial --frozen python tutorial/export.py` |
| Build the standalone guides ZIP without rendering | `uv run --project tutorial --frozen python tutorial/build.py --guides-only` |
| Preview a chapter | `uv run --project tutorial --frozen python tutorial/film.py --lang zh --chapter go --output tutorial/release/go-preview.mp4` |
| Inspect a shot | `uv run --project tutorial --frozen python tutorial/film.py --lang en --line first-reply --width 1280 --output tutorial/release/card.mp4` |
| Repackage existing HD movies after editing the player or notes | `uv run --project tutorial --frozen python tutorial/build.py --package-only` |
| Check sources, notes and both HD movies | `uv run --project tutorial --frozen python tutorial/verify.py --movies 1080 --sheets` |

To share the editable source, commit the lesson in the full Git repository and run `python tutorial/source.py`. It exports HEAD to `tutorial/release/CyberHand-01-source.zip` and writes a companion `.sha256` checksum. The archive includes both production guides, fonts, licenses, native artwork, edited voice takes, scripts and lockfiles. Extract it and run the build command above from the folder containing the bundled README. Extra assets are only needed to recapture the interface or synthesize new speech.

Use `--clean` on `film.py` to omit burned-in captions. Use `--voice-only` to keep only the narration. Re-render an edition after changing its visuals, script, audio or timing. `--package-only` checks media properties and chapter positions. It cannot detect a new picture of the same length.

To check every resolution, use `--movies 1080 2160`. The verifier decodes the files, checks timestamps and blank frames, compares a frame in every shot against the artwork and matches each spoken line against the decoded audio. It measures audio peaks and chapter loudness, and checks subtitle text and chapter times. Reports and optional contact sheets go to `tutorial/.build/checks/`. Font rasterization and encoded bytes can vary across CPU and GPU backends.

## Change one line

In the [lesson sources](../tutorial/lessons/), `zh` and `en` hold the transcript and caption spelling. `say` contains the Chinese pronunciation script. `voice_en` can adjust English pronunciation independently. [reading.jsonl](../tutorial/lessons/reading.jsonl) maps Chinese phrases to tone-numbered pinyin. Change `take_zh` or `take_en` to request another delivery. `rate_zh` and `rate_en` are the synthesizer's length multipliers. Lower values give faster speech. Each recording signature includes only the settings that affect that line.

In Chinese narration, use 赛博憨豆 for the sound of CyberHand. Keep CyberHand in captions, artwork and copyable text. Set Manbo’s pace on each take during synthesis. Keep only the brand and title on the opening image and credit the AI voice at the end.

The [technical glossary](../tutorial/lessons/terms.json) gives BertVITS2pp the phones for English terms in the Chinese track. Enter the complete group exactly as it appears in the reading copy, including case and spaces, for example `Node JS`. The build lists missing entries. When a reading changes, record only the affected lines. The Chinese pronunciation script includes the terms used in this cut. In that script, 航 cues the háng sound of 行 in 命令行 and 这一行. The verb 运行 keeps xíng.

Write the commands as `C. | H.` and `C. | H. | H.` in the reading copy. The [recording script](../tutorial/voice/record.py) records each segment separately so the two H sounds remain distinct. Both editions use the same letter sounds with 31 milliseconds of added silence between successive letters. After recording `npm-components`, `check-start` or `check-tray`, check these timings in seconds relative to the trimmed take.

- `letters_zh` and `letters_en` control key presses and terminal highlights. Chinese has an additional H in the explanation before the full command.
- `breaks_zh` and `breaks_en` set the subtitle changes for manually split lines. Exclude the lead-in before speech.
- Preview with `uv run --project tutorial --frozen python tutorial/film.py --lang en --line npm-components check-start check-tray --raw --output tutorial/release/spelling.mp4`. Confirm both H sounds have matching highlights before packing. Re-export the player and captions and update the chapter times in both guides.

To synthesize new speech, point the importer at an upstream Git checkout containing `outputs/曼波.pt` and `pretrained/ModernBERT-CJE-large/`. It exports selected code at a pinned commit and copies verified model files into this worktree's `tutorial/.build/BertVITS2pp/`. Alternatively, use `--fetch` in place of `--local ...` to download from GitHub and Hugging Face. Run `--check` to verify an existing copy.

```sh
uv run --project tutorial --frozen python tutorial/voice/prepare.py --local /path/to/BertVITS2pp
uv run --project tutorial/voice --frozen --extra cpu python tutorial/voice/record.py --lang zh --line go-header
uv run --project tutorial --frozen python tutorial/film.py --lang zh --line go-header --raw --output tutorial/release/voice-preview.mp4
uv run --project tutorial --frozen python tutorial/timeline.py --lang zh --line go-header
```

On a CUDA 13 system, use `--extra cu130` instead of `--extra cpu` for the voice command. The raw preview reads the latest signed FLAC take. The last command packs the approved take as Opus and updates its digest in `tutorial/assets/narration/`. The two Chinese documents are `CyberHand-01-zh-script.md` for the transcript and `CyberHand-01-zh-tts.md` for the pronunciation copy.

For a recording you have permission to use, place a mono WAV at `tutorial/.build/my-voice/zh/go-header.wav` and run the following command. If you replace the voice, update the onscreen credit, player, handout, metadata and licensing notices before distributing the new edit.

```sh
uv run --project tutorial --frozen python tutorial/timeline.py --lang zh --line go-header --recordings tutorial/.build/my-voice
```

## Recording and verification

- [routes.json](../tutorial/lessons/routes.json) lists provider documentation, model IDs, protocols and base URLs. [notes.py](../tutorial/notes.py) builds the copyable handouts. Diagrams explain the routes through provider consoles. CyberHand configuration uses native forms and dummy secret entries. Cloud lessons were checked against provider documentation and client form behavior. Paid calls were not made to every service.
- [installation.py](../tutorial/capture/installation.py) installs a pinned npm release in a disposable prefix and records the version lines from both short commands. `check_header.py` checks the packaged CLI against an isolated loopback service for a missing Go header, repeated requests within a task and a new task. It never contacts a cloud workspace.
- [record.py](../tutorial/capture/record.py) exports a pinned product tree into `tutorial/.build/product/`. Test entry points run only in this copy. CyberHand handles form layout, hit testing, saving, model selection, the editor, tray icon, native menus, settings, reply surfaces and pointer. The offline renderer adds camera moves and ink. A reshoot requires Git history containing the product commit, the [source build environment](install.md#从源码构建) and a graphics device. Run `tutorial/capture/record.py`, then `tutorial/capture/pack.py` to store and verify the surfaces losslessly.
- The [tray capture](../tutorial/capture/tray.rs) runs in the offline product copy. It checks the icon pixel by pixel at the original 32 pixels before rendering the same geometry and lighting at 1024 pixels with adjusted edge coverage. The compositor downsamples this image for each close-up.
- [reply.py](../tutorial/capture/reply.py) records new first-message results. Supply `--ollama`, a dedicated `--models` directory containing the lesson model and `--test` pointing at the instrumented Harness test executable. Pass `--cli` as well to record the terminal example, or omit `--test` for a terminal-only recording. A private Ollama listens on a random loopback port with cloud access disabled. The relay admits only `show` and `handoff`. Review the two text cards in `.build/replies.json` before replacing `assets/replies.json` and recording the surfaces again. Model output varies. Keep private sessions, user settings and service logs out of the export.
- The UI comes from [33b0146](https://github.com/MoYeRanqianzhi/CyberHand/commit/33b01465f3841929320187ddcab5b898e3cc2f79). [commands.json](../tutorial/assets/commands.json) records the actual versions separately from the example in the film. A standalone `show` displays the card. A separate `handoff` ends the task. The terminal inserts show the model key and the `message` field from the returned JSON.

## Updating the model choices

[routes.json](../tutorial/lessons/routes.json) drives the models, endpoints and input types. Check both the provider’s model card and the plan or gateway catalog. For instance, direct OpenAI shows Image, Audio and Video. The OpenRouter example adds Image and Audio for the same model according to that gateway’s list. Follow the plan’s own documentation for older plans. File inputs are separate from live calls. The client protocol also determines what attachments can be sent. For a new model, retime `clicks_zh` and `clicks_en` in input order. Each value is a fraction of the duration of that shot in that language.

[examples.py](../tutorial/examples.py) creates the same documents for the screen and guide. To check the sixteen examples and the environment-variable alternative in temporary directories, pass a built CLI to the first command. The second checks the Go header against a loopback service.

```sh
uv run --project tutorial --frozen python tutorial/capture/check_examples.py --cli /path/to/cyberhand
uv run --project tutorial --frozen python tutorial/capture/check_header.py /path/to/cyberhand
```

For a fresh response, first run `uv run --project tutorial --frozen python tutorial/capture/record.py --prepare-reply`. This builds the test hooks and prints the path for `reply.py --test`. After changing the local model or greeting, replace both replies before recording the surfaces. The recorder reads saved models back from disk to check inputs, outputs, tools and selection. Verification matches each click against the native hit boxes.

An isolated Ollama server running `qwen3.5:4b` delivered [both recorded cards](../tutorial/assets/replies.json). Each run called `show` separately, then finished through a separate `handoff`. The cards read “已连接” and “Connected.” The [terminal receipt](../tutorial/assets/terminal.json) keeps only the full model name, command and returned `message`. Asking for OK alone sometimes produced extra greetings. The recorded command explicitly asks for OK via `handoff`.

After changing the terminal example, record it with `reply.py --cli`, check `tutorial/.build/terminal.json` and replace `tutorial/assets/terminal.json`. When changing the local model, also record both cards. Packing requires a complete shoot of the current form data, prompts and cards. An interrupted or partial `--test` recording cannot replace the published set.

## Credits and reuse

Both editions use edited AI-generated speech from KdaiP's [BertVITS2pp](https://github.com/KdaiP/BertVITS2pp) and [Manbo checkpoint](https://huggingface.co/KdaiP/BertVITS2pp_finetuned). The fine-tuned weights and the distributed [narration files](../tutorial/assets/narration/README.md) carry [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/). Retain attribution and the AI disclosure, identify edits, and observe the noncommercial and share-alike terms. For commercial publication, obtain permission or use separately cleared narration.

The [font directory](../tutorial/assets/fonts/) includes SIL OFL 1.1 notices for Inter, Noto Sans SC and JetBrains Mono. [mix.py](../tutorial/mix.py) generates the score and interface sounds. Code uses the repository's [MIT license](../LICENSE).

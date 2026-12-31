# Lesson 01 · Install and connect

[中国话](tutorial-video.md) · [Installation](install.md) · [Configuration](configuration.md) · [Floating window](harness.md)

The English edition runs about 18 minutes 07 seconds. The Chinese edition runs about 18 minutes 26 seconds. Each has 27 chapters. Extract `CyberHand-01-offline.zip` before opening `index-en.html` or `index.html`. The movies, transcript, subtitles and setup guide work from disk. Provider websites, installer downloads and remote models need an internet connection.

Watching on a streaming site? Download `CyberHand-01-guides.zip` and open the same entry page after extraction. You can search the chapters on a second screen and copy commands and provider settings. The compact download also includes both transcripts and subtitle tracks.

## Follow along

1. **Pick an installation method.** Send the installation skill to an agent that can read pages and run commands. Ask it to walk you through each step, or install on your own. For one-command installation, check the repository and script address, copy the complete line for your OS, then jump to Set up your path. You can also use npm or review the script first.
2. **Check the two programs.** In a new terminal run `ch --version` and `chh --version`. Check both program names and matching versions. The number `1.1.4514` on screen is an example. Use `ch` for the command line. Run `chh` to open the floating window.
3. **Use the tray.** Click the icon to show the input box. On Windows, right-click and choose Settings to change shortcuts or select a microphone. To open setup choose Model, then Manage providers and models. Typing `/providers` in the floating window opens the same page.
4. **Choose a provider.** Start with the full OpenAI walkthrough, then jump to your own provider. Select inputs to match that endpoint, region and plan. Main models need text input, text output and tools. Save the provider, add and save the model, then select Use model. **OpenCode Go requires `x-opencode-session` in Session header.** Enter only the name. CyberHand supplies the value.
5. **Prefer an editor?** Back up your settings in `~/.cyberhand/`. Merge your provider and model from the notes. Keep credentials in `auth.json` or an environment variable. Set the terminal default in `config.json` and optionally override it in `app.json` for the window. Check with `ch models`. When the app is idle, reload from the tray or type `/reload`.
6. **Get your first reply.** In the floating window, send `Call show alone with the text Connected.` The Connected card completes the lesson. Ask CyberHand to teach you the next step using its built-in skill.

| Chapter | English | 中国话 |
| --- | --- | --- |
| Ask an agent to install it | 00:00 | 00:00 |
| One-command installation | 00:46 | 00:43 |
| Install with npm | 01:28 | 01:27 |
| Review the script before installing | 02:05 | 02:06 |
| Set up your path | 02:35 | 02:35 |
| Check the install and launch | 02:56 | 02:57 |
| Use the system tray | 03:48 | 03:48 |
| Connect a model | 04:22 | 04:18 |
| OpenAI walkthrough | 05:08 | 05:08 |
| Anthropic and Claude | 06:40 | 06:39 |
| Third-party gateways and OpenRouter | 07:12 | 07:14 |
| DeepSeek | 07:51 | 07:55 |
| Alibaba Cloud Model Studio API | 08:18 | 08:24 |
| Qwen subscriptions | 08:54 | 09:01 |
| QwenCloud Token Plan | 09:31 | 09:38 |
| Model Studio Token Plan | 09:56 | 10:06 |
| Model Studio Coding Plan | 10:25 | 10:34 |
| MiniMax | 10:52 | 10:59 |
| GLM and Z.ai | 11:23 | 11:27 |
| Kimi and Moonshot | 11:55 | 12:00 |
| Xiaomi MiMo | 12:24 | 12:27 |
| OpenCode Go and the session header | 12:52 | 12:57 |
| Ollama subscriptions and cloud models | 13:42 | 13:49 |
| Run a local model with Ollama | 14:34 | 14:43 |
| Edit the configuration files | 15:29 | 15:40 |
| Send your first message | 16:43 | 16:56 |
| Fix a connection problem | 17:20 | 17:37 |

Search for a provider, model or step. Expand the transcript to replay a sentence. Switching languages preserves the step and playback speed. The two recordings of `ch` and `chh` also align letter by letter. The input checkboxes follow matching actions across both cuts. Expand the JSON example in any provider chapter to copy its `models.json`. Choose “See file setup” from a provider chapter to load matching sample files for that provider, or select one in the file chapter. The film and the printable guide use DeepSeek. With the movie focused, use Space to pause, the arrow keys to move five seconds, `M` to mute and `F` for full screen. Append `#auto`, `#tray`, `#go`, `#local`, `#files` or `#first` to the player filename to open a specific chapter.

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

Write the commands as `C. | H.` and `C. | H. | H.` in the reading copy. The [recording script](../tutorial/voice/record.py) records each segment separately so the two H sounds remain distinct. After recording `npm-components`, `check-start` or `check-tray`, check these timings in seconds relative to the trimmed take.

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

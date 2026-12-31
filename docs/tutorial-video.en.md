# Lesson 01 · Install and connect

[中国话](tutorial-video.md) · [Installation](install.md) · [Configuration](configuration.md) · [Floating window](harness.md)

The English edition runs about 16 minutes 25 seconds. The Chinese edition runs about 18 minutes 23 seconds. Each has 23 chapters. Extract `CyberHand-01-offline.zip` before opening `index-en.html` or `index.html`. The movies, transcript, subtitles and setup guide work from disk. Provider websites, installer downloads and remote models need an internet connection.

Watching on a streaming site? Download `CyberHand-01-guides.zip` and open the same entry page after extraction. You can search the chapters on a second screen and copy commands and provider settings. The compact download also includes both transcripts and subtitle tracks.

## Follow along

1. **Pick an installation method.** If you have an agent that can read websites and run local commands, send it the complete prompt in the first chapter. It includes a link to the installation skill. The skill doubles as a tutorial. Ask your agent to teach you, or follow the video using npm or the release script.
2. **Check both programs.** In a new terminal run `ch --version` and `chh --version`. Once both versions appear, run `chh`. Enter `/providers` in the floating window.
3. **Choose a provider.** Watch the model overview and the complete OpenAI walkthrough, then jump to your provider. Copy its settings from the notes. Save the provider, add and save a model, then select Use model. **OpenCode Go requires `x-opencode-session` in Session header.** Enter the name alone. CyberHand supplies the value for each task.
4. **Get your first reply.** In the floating window, send `Call show alone with the text Connected.` The Connected card completes the lesson. Ask CyberHand to teach you the next step using its built-in skill.

| Chapter | English | 中国话 |
| --- | --- | --- |
| Ask an agent | 00:00 | 00:00 |
| npm | 00:54 | 01:00 |
| Release scripts | 01:51 | 02:07 |
| Connect a model | 03:45 | 04:10 |
| OpenAI walkthrough | 04:31 | 04:59 |
| OpenCode Go | 12:09 | 13:29 |
| Ollama subscription | 13:05 | 14:29 |
| Local Ollama | 13:56 | 15:29 |
| Send a message | 14:54 | 16:36 |
| Troubleshooting | 15:38 | 17:29 |

Search for a provider, model or step. Expand the transcript to replay a sentence. Switching languages preserves the step and playback speed. With the movie focused, use Space to pause, the arrow keys to move five seconds, `M` to mute and `F` for full screen. Append `#go`, `#local` or `#first` to the player filename to open a specific chapter.

## Build in a fresh checkout

Use [uv](https://docs.astral.sh/uv/) and Python 3.12. Run the commands at the repository root. The first dependency sync needs network access. Once the wheels are cached, add `--offline` to the uv command. Rendering and voice synthesis have separate lockfiles and environments under `tutorial/.venv/` and `tutorial/voice/.venv/`.

```sh
uv run --project tutorial --frozen python tutorial/build.py
```

The default CPU build uses Skia and PyAV. It writes two 1080p MP4s, the materials, both ZIPs and `SHA256SUMS` under `tutorial/release/`. Each edition's `-description.txt` includes chapter times, the installation prompt, the first message and narration credits for publication. The checkout includes the approved voice recordings and native interface surfaces. Rebuilding the movies requires no voice model, Rust, Node.js, CyberHand installation, desktop session, system fonts or provider account.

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

Use `--clean` on `film.py` to omit burned-in captions. Use `--voice-only` to keep only the narration. Re-render an edition after changing its visuals, script, audio or timing. `--package-only` checks media properties and chapter positions. It cannot detect a new picture of the same length.

To check every resolution, use `--movies 1080 2160`. The verifier decodes the files, checks timestamps and blank frames, compares a frame in every shot against the artwork and matches each spoken line against the decoded audio. It measures audio peaks and chapter loudness, and checks subtitle text and chapter times. Reports and optional contact sheets go to `tutorial/.build/checks/`. Font rasterization and encoded bytes can vary across CPU and GPU backends.

## Change one line

In the [lesson sources](../tutorial/lessons/), `zh` and `en` hold the transcript and caption spelling. `say` contains the Chinese pronunciation script. `voice_en` can adjust English pronunciation independently. [reading.jsonl](../tutorial/lessons/reading.jsonl) maps Chinese phrases to tone-numbered pinyin. Change `take_zh` or `take_en` to request another delivery. `rate_zh` and `rate_en` are the synthesizer's length multipliers. Each recording signature includes only the settings that affect that line.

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
- [record.py](../tutorial/capture/record.py) exports a pinned product tree into `tutorial/.build/product/`. Test entry points run only in this copy. CyberHand handles form layout, hit testing, saving, model selection, WGPU editing and reply surfaces, and the native pointer. The offline renderer adds camera moves and ink. A reshoot requires Git history containing the product commit, the [source build environment](install.md#从源码构建) and a graphics device. Run `tutorial/capture/record.py`, then `tutorial/capture/pack.py` to store and verify the surfaces losslessly.
- [reply.py](../tutorial/capture/reply.py) records new first-message results. Supply `--ollama`, a dedicated `--models` directory containing the lesson model and `--test` pointing at the instrumented Harness test executable. Optionally pass `--cli` to test the terminal examples. A private Ollama listens on a random loopback port with cloud access disabled. The relay admits only `show` and `handoff`. Review the two text cards in `.build/replies.json` before replacing `assets/replies.json` and recording the surfaces again. Model output varies. Keep private sessions, user settings and service logs out of the export.
- The UI comes from [33b0146](https://github.com/MoYeRanqianzhi/CyberHand/commit/33b01465f3841929320187ddcab5b898e3cc2f79). Installation and header checks used the npm `0.1.0-alpha.21` package. The first replies came from `qwen3:4b` on Ollama `0.40.26` with a 32768-token context. A standalone `show` displays the card. A separate `handoff` ends the task. The terminal inserts show the model key and the `message` field from the returned JSON.

## Credits and reuse

Both editions use edited AI-generated speech from KdaiP's [BertVITS2pp](https://github.com/KdaiP/BertVITS2pp) and [Manbo checkpoint](https://huggingface.co/KdaiP/BertVITS2pp_finetuned). The fine-tuned weights and the distributed [narration files](../tutorial/assets/narration/README.md) carry [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/). Retain attribution and the AI disclosure, identify edits, and observe the noncommercial and share-alike terms. For commercial publication, obtain permission or use separately cleared narration.

The [font directory](../tutorial/assets/fonts/) includes SIL OFL 1.1 notices for Inter, Noto Sans SC and JetBrains Mono. [mix.py](../tutorial/mix.py) generates the score and interface sounds. Code uses the repository's [MIT license](../LICENSE).

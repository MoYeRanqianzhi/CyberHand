# 教程第一课 · 安装与配置

[English](tutorial-video.en.md) · [安装文档](install.md) · [模型配置](configuration.md) · [桌面浮窗](harness.md)

第一课从安装讲到收到第一张回复卡片。中文约 14 分 06 秒，英文约 13 分 44 秒，各有 23 章。拿到 `CyberHand-01-offline.zip` 后先完整解压，打开 `index.html` 或 `index-en.html`。视频、字幕、讲稿和讲义都在包内。查看服务商网站、下载安装包和连接云端模型时才需要联网。

在视频平台上跟课，可以只下载 `CyberHand-01-guides.zip`。解压后打开同名入口，用章节搜索找到自己的平台，复制命令和配置值。讲义包包含两种语言的逐句稿和字幕，适合放在另一块屏幕上对照。

## 跟着做

1. **选一种安装方式。** 已有能读网页、执行本地命令的助手，就把第一章的安装提示词和链接一起发给它。安装 Skill 也可以用来学操作。请现有助手带着你装，或者继续跟着视频用 npm 或官方脚本安装。
2. **确认安装。** 在新终端中分别运行 `ch --version` 和 `chh --version`。两个都显示版本后，运行 `chh` 打开浮窗。命令行工具是 `ch`，启动浮窗要再加一个 `h`。在浮窗输入 `/providers`，打开模型配置。
3. **只看要用的服务商。** 先看「接入模型」和 OpenAI 的完整演示。其他平台直接点章节，复制讲义里的参数。保存渠道，再添加并保存模型，点「设为主模型」。用 OpenCode Go 时，**会话请求头必须填 `x-opencode-session`**。只填名称，CyberHand 自动为任务填写值。
4. **发送第一条消息。** 把 `单独调用 show，正文写“已连接”。` 粘贴到浮窗，按回车。收到「已连接」卡片，就完成了第一课。接下来可以直接请 CyberHand 用内置 Skill 教你下一步。

| 位置 | 中国话 | English |
| --- | --- | --- |
| 先让 Agent 帮你装 | 00:00 | 00:00 |
| 手动安装 · npm | 00:43 | 00:46 |
| 手动安装 · 官方脚本 | 01:35 | 01:34 |
| 检查安装与启动 | 02:23 | 02:22 |
| 接入模型 · 先看这里 | 03:10 | 03:13 |
| OpenAI · 完整配置 | 03:47 | 03:50 |
| Anthropic · Claude | 05:08 | 05:09 |
| 第三方中转 · OpenRouter | 05:37 | 05:36 |
| DeepSeek | 06:10 | 06:07 |
| 阿里云百炼 · 按量计费 | 06:34 | 06:31 |
| 千问订阅 · 先分清入口 | 07:06 | 07:01 |
| QwenCloud · Token Plan | 07:39 | 07:34 |
| 百炼 · Token Plan | 08:00 | 07:52 |
| 百炼 · 旧版 Coding Plan | 08:25 | 08:16 |
| MiniMax | 08:43 | 08:35 |
| 智谱 · GLM | 09:06 | 09:01 |
| Kimi · 月之暗面 | 09:32 | 09:26 |
| 小米 · MiMo | 09:55 | 09:50 |
| OpenCode Go · 会话请求头 | 10:20 | 10:12 |
| Ollama 订阅 · 云端模型 | 11:06 | 10:57 |
| Ollama · 本地模型 | 11:51 | 11:41 |
| 发送第一条消息 | 12:43 | 12:27 |
| 遇到报错怎么办 | 13:24 | 13:04 |

播放器中搜索平台、模型或步骤即可跳转。字幕在画面里，暂停也能看清。展开逐句讲稿可以点选一句重听。切换语言会保留当前步骤和语速。讲到 `ch`、`chh` 时，两种语言按字母同步。视频获得焦点时，空格用来暂停或播放，左右方向键前后跳五秒，`M` 静音，`F` 切换全屏。也可在入口文件名后加 `#go`、`#local` 或 `#first`，直接进入相应章节。

## 在自己的检出目录里构建

从仓库根目录运行以下命令。使用 [uv](https://docs.astral.sh/uv/) 和 Python 3.12。首次同步依赖需要联网，已缓存依赖可以给 uv 加 `--offline`。渲染环境在 `tutorial/.venv/`，配音环境在 `tutorial/voice/.venv/`。两个目录都由各自的 `uv.lock` 管理。

```sh
uv run --project tutorial --frozen python tutorial/build.py
```

默认构建使用 CPU、Skia 和 PyAV，在 `tutorial/release/` 输出两版 1080p MP4、学习资料、离线包、独立讲义包和 `SHA256SUMS`。每种语言的 `-description.txt` 文件可直接用作发布简介，包含当版的章节时间、安装提示词、首条消息和配音署名。画面和逐句定稿音轨已经随工程保存。只重建成片时无需安装 CyberHand、Rust、Node.js、音色模型或系统字体，也不用打开桌面或登录模型账号。

有支持 NVENC 的 NVIDIA 显卡和可用的桌面 OpenGL 驱动时，可以同时输出独立的 4K 文件。压缩包只放两份 1080p 正片，目录中的播放器可在高清和 4K 之间切换。

```sh
uv run --project tutorial --frozen --extra gpu python tutorial/build.py --gpu --with-4k
```

| 用途 | 命令 |
| --- | --- |
| 仅生成讲义、字幕和章节页 | `uv run --project tutorial --frozen python tutorial/export.py` |
| 单独打包双语讲义，无需成片 | `uv run --project tutorial --frozen python tutorial/build.py --guides-only` |
| 试剪一章 | `uv run --project tutorial --frozen python tutorial/film.py --lang zh --chapter go --output tutorial/release/go-preview.mp4` |
| 检查一个镜头 | `uv run --project tutorial --frozen python tutorial/film.py --lang en --line first-reply --width 1280 --output tutorial/release/card.mp4` |
| 更新资料并重打包已有高清正片 | `uv run --project tutorial --frozen python tutorial/build.py --package-only` |
| 核对素材、文稿和两部高清正片 | `uv run --project tutorial --frozen python tutorial/verify.py --movies 1080 --sheets` |

单独渲染时，`--clean` 去掉画面内字幕，`--voice-only` 只保留说话声。修改正文、表单、音轨或节奏后要重新渲染受影响的版本。仅更新讲义和播放器才使用 `--package-only`。该选项核对章节和媒体参数，不会识别时长不变的画面改动。

交片检查可以用 `--movies 1080 2160` 一起解码两种清晰度。它逐帧检查时间戳和空白画面，按讲稿抽取每个镜头与离线绘制的参考帧比对，逐句比对解码音频，并检查 AAC 峰值、章节响度、字幕和章节时间。报告和抽帧表在 `tutorial/.build/checks/`。CPU 和不同显卡的字体抗锯齿及编码结果会有细微差别。

## 改一句话

[lesson 文件](../tutorial/lessons/)中的 `zh` 和 `en` 是讲稿、逐句稿和字幕的正式拼写。`say` 是中文 TTS 稿，`voice_en` 可单独调整英文发音。多音字用 [reading.jsonl](../tutorial/lessons/reading.jsonl) 中的短语和带声调拼音控制。修改 `take_zh`、`take_en` 可以换一次发音，`rate_zh`、`rate_en` 是合成器的时长倍率。数值越小，说得越快。音频签名只包含这一句相关的发音设置。

中文配音将 CyberHand 读作「赛博憨豆」。这一写法只用于发音，字幕、画面和可复制的内容保留 CyberHand。曼波的语速在合成时逐句调整，片头只放品牌和课名，AI 配音署名放在片尾。

读命令时用 `C. | H.` 和 `C. | H. | H.`。竖线把朗读稿分成独立片段，[录音脚本](../tutorial/voice/record.py)单独录下每个字母。这样最后两个 h 有各自的起音。重录 `npm-components`、`check-start` 或 `check-tray` 时，按裁掉首尾静音后的录音检查以下时间，单位为秒。

- `letters_zh` 和 `letters_en` 控制按键及终端里的字母高亮。中文说「再加一个 h」的那次也有单独标记。
- `breaks_zh` 和 `breaks_en` 控制手动分句处的字幕切换。时间不包含镜头开始的留白。
- 用 `uv run --project tutorial --frozen python tutorial/film.py --lang zh --line npm-components check-start check-tray --raw --output tutorial/release/spelling.mp4` 试听。确认两个 h 分开、画面跟上配音后再封装。重新导出播放器和字幕，并同步两份制作指南里的章节时间。

只有重新合成配音时才需要 BertVITS2pp。把命令里的路径换成包含上游 Git 历史、`outputs/曼波.pt` 和 `pretrained/ModernBERT-CJE-large/` 的目录。导入脚本只取固定提交中的指定代码和校验通过的模型文件，放入本工作树的 `tutorial/.build/BertVITS2pp/`。也可用 `--fetch` 代替 `--local ...` 从 GitHub 和 Hugging Face 下载，或用 `--check` 核对已有副本。

```sh
uv run --project tutorial --frozen python tutorial/voice/prepare.py --local /path/to/BertVITS2pp
uv run --project tutorial/voice --frozen --extra cpu python tutorial/voice/record.py --lang zh --line go-header
uv run --project tutorial --frozen python tutorial/film.py --lang zh --line go-header --raw --output tutorial/release/voice-preview.mp4
uv run --project tutorial --frozen python tutorial/timeline.py --lang zh --line go-header
```

支持 CUDA 13 的机器可将配音命令里的 `--extra cpu` 换成 `--extra cu130`。`--raw` 试听的是这次合成的 FLAC。最后一条命令才会把选中的一句压成 Opus，连同校验值写入 `tutorial/assets/narration/`。默认构建只认已封装的定稿。导出后，正字稿和中文读音稿分别是 `CyberHand-01-zh-script.md` 和 `CyberHand-01-zh-tts.md`。

也可以放入已经获准使用的单声道 WAV。例如将录音存成 `tutorial/.build/my-voice/zh/go-header.wav`，运行下列命令。换音色后同步修改片内署名、播放器、讲义、元数据及授权说明，重新检查对应的公开版本。

```sh
uv run --project tutorial --frozen python tutorial/timeline.py --lang zh --line go-header --recordings tutorial/.build/my-voice
```

## 取景与复核

- [routes.json](../tutorial/lessons/routes.json) 保存模型名、协议、地址和各平台文档。[notes.py](../tutorial/notes.py) 生成可复制的讲义。平台控制台用路径图解，渠道和模型配置取自真实产品界面。示例密钥只用于产生遮罩。云端部分依据平台文档和客户端真实表单操作，未逐家调用付费接口。
- [installation.py](../tutorial/capture/installation.py) 把指定 npm 发布版装入工作树下的临时前缀，记录两条短命令的实际版本。`check_header.py` 使用该 CLI 和隔离的回环服务，分别检查 OpenCode Go 缺失请求头、同一任务重复请求和下一次任务。它不会访问云端工作区。
- [record.py](../tutorial/capture/record.py) 在 `tutorial/.build/product/` 解出固定产品提交，只给这份副本加测试入口。CyberHand 的表单布局、命中测试、保存和选择逻辑、WGPU 输入框、回复卡和原生光标均由产品代码执行。教学运镜和手写批注在离线合成时叠加。重拍需要包含该提交的完整 Git 历史，以及[源码构建环境](install.md#从源码构建)和可用的图形设备。依次运行 `tutorial/capture/record.py` 和 `tutorial/capture/pack.py`。后者无损保存画面并校验还原结果。
- [reply.py](../tutorial/capture/reply.py) 只在需要重录第一条回复时使用。提供 `--ollama`、仅含课程模型的独立 `--models` 目录和 `--test` 指定的 Harness 测试程序。可另传 `--cli` 复核命令行。用随机回环端口运行 Ollama，禁用云端，限制工具为 `show` 和 `handoff`。审阅 `.build/replies.json` 的两张文字卡片，再替换 `assets/replies.json` 并重新取景。模型输出会随运行而变化。不要把原始会话、个人配置或服务日志打包。
- 本集取景使用 [33b0146](https://github.com/MoYeRanqianzhi/CyberHand/commit/33b01465f3841929320187ddcab5b898e3cc2f79) 的界面。安装和请求头复核使用 npm `0.1.0-alpha.21`。首次回复取自 Ollama `0.40.26` 的 `qwen3:4b`，上下文为 32768。`show` 会显示卡片，`handoff` 单独结束任务。命令行展示 JSON 中的模型名和 `message` 字段。

## 署名和复用

配音由 AI 合成并剪辑，采用 KdaiP 的 [BertVITS2pp](https://github.com/KdaiP/BertVITS2pp) 和[曼波权重](https://huggingface.co/KdaiP/BertVITS2pp_finetuned)。权重及本工程分发的[配音素材](../tutorial/assets/narration/README.md)使用 [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/)。公开时保留来源和 AI 合成说明，标明改动，遵守非商业及相同方式共享条件。商业发布前请取得相应授权或换用已获授权的配音。

[字体目录](../tutorial/assets/fonts/)保留 Inter、Noto Sans SC、JetBrains Mono 的 SIL OFL 1.1 许可。背景乐和界面音效由 [mix.py](../tutorial/mix.py) 合成。程序代码按仓库的 [MIT 许可](../LICENSE)发布。

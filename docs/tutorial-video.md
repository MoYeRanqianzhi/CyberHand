# 教程第一课 · 安装与配置

[English](tutorial-video.en.md) · [安装文档](install.md) · [模型配置](configuration.md) · [桌面浮窗](harness.md)

[第一课](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01) · [中文 MP4 1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-1080p.mp4) · [中文 MP4 4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-2160p.mp4)

第一课从安装讲到收到第一张回复卡片。中文约 19 分 49 秒，英文约 19 分 29 秒。两版视频都带字幕和 28 个章节标记，下面的时间表列出了每个平台在两版中的位置。

## 跟着做

1. **选一种安装方式。** 可以把第一章的提示词和链接一起发给能读取网页、执行命令的 Agent，请它按照安装 Skill 代装或逐步教你。自己安装先看 npm。接下来连续演示官方脚本的两种用法，核对地址后直接运行，或先下载检查。用脚本安装后再设置路径。想从源码编译，跳到 Cargo。
2. **核对安装结果。** 在新终端运行 `ch --version` 和 `chh --version`。确认返回的程序名和版本，画面里的 `1.1.4514` 只是示例。命令行用 `ch`，打开桌面浮窗用 `chh`。
3. **从托盘打开设置。** 单击图标唤出浮窗。Windows 右键点击图标，从「设置」修改快捷键或选择麦克风，从「主模型」进入「配置渠道与模型」。浮窗输入 `/providers` 可以打开同一页。
4. **选一个模型平台。** 初次配置先看 OpenAI 完整演示，再到你使用的平台复制配置。输入类型按该渠道、地域和套餐勾选。主模型要有文本输入、文本输出和工具调用。保存渠道，添加并保存模型，点「设为主模型」。**OpenCode Go 的会话请求头要填 `x-opencode-session`**。只填名称，CyberHand 自动生成值。
5. **也可以直接编辑文件。** 在 `~/.cyberhand/` 里备份已有文件，按讲义合并渠道和模型。凭据放在 `auth.json` 或环境变量里。用 `config.json` 配置命令行默认模型。浮窗可用 `app.json` 单独选择。保存后运行 `ch models` 核对，等浮窗空闲，从托盘重新读取配置或输入 `/reload`。
6. **发送第一条消息。** 在浮窗发送 `单独调用 show，正文写“已连接”。`。收到「已连接」卡片就完成了第一课。接下来可以请 CyberHand 用内置 Skill 教你下一步。

如果选择 Cargo，先装好 Rust 和编译工具。从发布页复制版本号，去掉开头的 `v`，保留预发布后缀。在同一个新终端运行自己系统的准备命令。出现提示后粘贴版本号，再复制编译命令。编译成功后运行 `cyberhand install-aliases`，再检查 `ch` 和 `chh`。

| 位置 | 中国话 | English |
| --- | --- | --- |
| 先让 Agent 帮你装 | 00:00 | 00:00 |
| 用 npm 安装 | 00:43 | 00:46 |
| 一键安装 · 官方脚本 | 01:38 | 01:38 |
| 先检查脚本再安装 | 02:06 | 02:07 |
| 脚本安装 · 设置路径 | 02:36 | 02:37 |
| 用 Cargo 编译安装 | 03:05 | 03:02 |
| 检查安装与启动 | 04:19 | 04:19 |
| 用鼠标操作 · 托盘菜单 | 05:06 | 05:10 |
| 接入模型 · 先看这里 | 05:38 | 05:44 |
| OpenAI · 完整配置 | 06:27 | 06:30 |
| Anthropic · Claude | 07:58 | 08:02 |
| 第三方中转 · OpenRouter | 08:33 | 08:34 |
| DeepSeek | 09:14 | 09:13 |
| 阿里云百炼 · 按量计费 | 09:43 | 09:40 |
| 千问订阅 · 先分清入口 | 10:21 | 10:16 |
| QwenCloud · Token Plan | 10:59 | 10:53 |
| 百炼 · Token Plan | 11:27 | 11:18 |
| 百炼 · 旧版 Coding Plan | 11:56 | 11:47 |
| MiniMax | 12:21 | 12:14 |
| 智谱 · GLM | 12:49 | 12:45 |
| Kimi · 月之暗面 | 13:22 | 13:17 |
| 小米 · MiMo | 13:49 | 13:46 |
| OpenCode Go · 会话请求头 | 14:20 | 14:14 |
| Ollama 订阅 · 云端模型 | 15:11 | 15:04 |
| Ollama · 本地模型 | 16:07 | 15:56 |
| 进阶 · 直接编辑配置文件 | 17:04 | 16:51 |
| 发送第一条消息 | 18:19 | 18:05 |
| 遇到报错怎么办 | 18:59 | 18:42 |

## 本地交互播放器

按下节步骤构建后，打开 `tutorial/release/index.html` 即可使用交互功能。单独观看 MP4 无需构建。

播放器中搜索平台、模型或步骤即可跳转。字幕在画面里，暂停也能看清。展开逐句讲稿可以点选一句重听。切换语言会保留当前步骤和语速。讲到 `ch`、`chh` 时，两种语言按字母同步。演示图片、音频和视频输入时，切换语言会对齐到同一个勾选动作。每个平台都附带可展开复制的 `models.json`。从平台章节点击「配置文件写法」，讲义会同时切换该平台的模型、凭据和默认模型示例。也可以在配置文件章节直接选择平台。视频和静态讲义都以 DeepSeek 为例。视频获得焦点时，空格用来暂停或播放，左右方向键前后跳五秒，`M` 静音，`F` 切换全屏。也可在入口文件名后加 `#npm`、`#auto`、`#scripts`、`#cargo`、`#tray`、`#go`、`#local`、`#files` 或 `#first`，直接进入相应章节。

## 在自己的检出目录里构建

从仓库根目录运行以下命令。使用 [uv](https://docs.astral.sh/uv/) 和 Python 3.12。首次同步依赖需要联网，已缓存依赖可以给 uv 加 `--offline`。渲染环境在 `tutorial/.venv/`，配音环境在 `tutorial/voice/.venv/`。两个目录都由各自的 `uv.lock` 管理。

```sh
uv run --project tutorial --frozen python tutorial/build.py
```

默认构建使用 CPU、Skia 和 PyAV，在 `tutorial/release/` 输出两版 1080p MP4、学习资料、离线包、独立讲义包和 `SHA256SUMS`。每种语言的 `-description.txt` 文件可直接用作发布简介，包含当版的章节时间、安装提示词、一键安装命令、首条消息和配音署名。画面和逐句定稿音轨已经随工程保存。只重建成片时无需安装 CyberHand、Rust、Node.js、音色模型或系统字体，也不用打开桌面或登录模型账号。

有支持 NVENC 的 NVIDIA 显卡和可用的桌面 OpenGL 驱动时，可以同时输出独立的 4K 文件。压缩包只放两份 1080p 正片，目录中的播放器可在高清和 4K 之间切换。

```sh
uv run --project tutorial --frozen --extra gpu python tutorial/build.py --gpu --with-4k
```

GitHub 上的 4K 单文件版从同一套画面直接渲染，使用 OpenGL 绘制、libx264 编码。以下命令分别生成中英文版。已有两份 1080p 正片时，再用下表的 `--package-only` 更新播放器和校验值。

```sh
uv run --project tutorial --frozen --extra gpu python tutorial/film.py --lang zh --width 3840 --gpu --encoder libx264
uv run --project tutorial --frozen --extra gpu python tutorial/film.py --lang en --width 3840 --gpu --encoder libx264
```

| 用途 | 命令 |
| --- | --- |
| 仅生成讲义、字幕和章节页 | `uv run --project tutorial --frozen python tutorial/export.py` |
| 单独打包双语讲义，无需成片 | `uv run --project tutorial --frozen python tutorial/build.py --guides-only` |
| 试剪一章 | `uv run --project tutorial --frozen python tutorial/film.py --lang zh --chapter go --output tutorial/release/go-preview.mp4` |
| 检查一个镜头 | `uv run --project tutorial --frozen python tutorial/film.py --lang en --line first-reply --width 1280 --output tutorial/release/card.mp4` |
| 更新资料并重打包已有高清正片 | `uv run --project tutorial --frozen python tutorial/build.py --package-only` |
| 核对素材、文稿和两部高清正片 | `uv run --project tutorial --frozen python tutorial/verify.py --movies 1080 --sheets` |

从完整 Git 仓库导出可独立构建的源码包时，先提交课件，再运行 `python tutorial/source.py`。脚本以本分支的 HEAD 为准，生成 `tutorial/release/CyberHand-01-source.zip` 和同名的 `.sha256` 文件。源码包包括制作指南、字体、许可、原生画面、定稿配音、两套构建脚本和锁文件。解压后在自带 README 所在目录运行上面的构建命令。只有重新取景、重新合成配音才需要准备相应的额外素材。

单独渲染时，`--clean` 去掉画面内字幕，`--voice-only` 只保留说话声。修改正文、表单、音轨或节奏后要重新渲染受影响的版本。仅更新讲义和播放器才使用 `--package-only`。该选项核对章节和媒体参数，不会识别时长不变的画面改动。

交片检查可以用 `--movies 1080 2160` 一起解码两种清晰度。它逐帧检查时间戳和空白画面，按讲稿抽取每个镜头与离线绘制的参考帧比对，逐句比对解码音频，并检查 AAC 峰值、章节响度、字幕和章节时间。报告和抽帧表在 `tutorial/.build/checks/`。CPU 和不同显卡的字体抗锯齿及编码结果会有细微差别。

## 改一句话

[lesson 文件](../tutorial/lessons/)中的 `zh` 和 `en` 是讲稿、逐句稿和字幕的正式拼写。`say` 是中文 TTS 稿，`voice_en` 可单独调整英文发音。多音字用 [reading.jsonl](../tutorial/lessons/reading.jsonl) 中的短语和带声调拼音控制。修改 `take_zh`、`take_en` 可以换一次发音，`rate_zh`、`rate_en` 是合成器的时长倍率。数值越小，说得越快。音频签名只包含这一句相关的发音设置。

中文配音将 CyberHand 读作「赛博憨豆」。这一写法只用于发音，字幕、画面和可复制的内容保留 CyberHand。曼波的语速在合成时逐句调整，片头只放品牌和课名，AI 配音署名放在片尾。

[英文术语表](../tutorial/lessons/terms.json)保存中文配音中使用的技术词及 BertVITS2pp 音素。按朗读稿中的大小写和分词添加完整词组，例如 `Node JS`。合成时按词组匹配，漏填会提示要补的词。只需重录用到该词的句子。中文读音稿末尾附本集用到的术语表。合成稿用「命令航」「这一航」提示读 háng，运行、执行仍读 xíng。

读命令时用 `C. | H.` 和 `C. | H. | H.`。竖线把朗读稿分成独立片段，[录音脚本](../tutorial/voice/record.py)单独录下每个字母。两种语言共用字母读音。相邻字母之间只加 31 毫秒静音，保留每个 h 的独立起音。重录 `npm-components`、`check-start` 或 `check-tray` 时，按裁掉首尾静音后的录音检查以下时间，单位为秒。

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
- [record.py](../tutorial/capture/record.py) 在 `tutorial/.build/product/` 解出固定产品提交，只给这份副本加测试入口。CyberHand 的表单布局、命中测试、保存和选择逻辑、输入框、托盘图标、弹出菜单、设置、回复卡和原生光标均由产品代码执行。教学运镜和手写批注在离线合成时叠加。重拍需要包含该提交的完整 Git 历史，以及[源码构建环境](install.md#从源码构建)和可用的图形设备。依次运行 `tutorial/capture/record.py` 和 `tutorial/capture/pack.py`。后者无损保存画面并校验还原结果。
- 托盘特写使用产品的图形和光照算法。取景时先还原默认 32 像素图标，逐像素比对，再按 1024 像素重新计算边缘覆盖。合成时按镜头尺寸缩小。[取景代码](../tutorial/capture/tray.rs)只在离线副本中运行。
- [reply.py](../tutorial/capture/reply.py) 只在需要重录第一条回复时使用。提供 `--ollama`、仅含课程模型的独立 `--models` 目录和 `--test` 指定的 Harness 测试程序。传入 `--cli` 可同时录制命令行。只传 `--cli` 可以单独重录终端结果。用随机回环端口运行 Ollama，禁用云端，限制工具为 `show` 和 `handoff`。审阅 `.build/replies.json` 的两张文字卡片，再替换 `assets/replies.json` 并重新取景。模型输出会随运行而变化。不要把原始会话、个人配置或服务日志打包。
- 本集取景使用 [33b0146](https://github.com/MoYeRanqianzhi/CyberHand/commit/33b01465f3841929320187ddcab5b898e3cc2f79) 的界面。安装收据见 [commands.json](../tutorial/assets/commands.json)。片中的示例版本独立于实际的构建记录。`show` 会显示卡片，`handoff` 单独结束任务。命令行展示 JSON 中的模型名和 `message` 字段。

## 更新模型或取景

渠道、模型和能力来自 [routes.json](../tutorial/lessons/routes.json)。先看厂商模型页，再核对该接口或套餐实际列出的输入。课程示例中，OpenAI 直连展示图片、音频和视频输入，OpenRouter 同名模型按网关目录只增加图片和音频。旧套餐按套餐文档选择。文件输入和实时通话分开。客户端使用的协议还决定了能发送的附件。模型变更时，更新对应镜头的 `clicks_zh`、`clicks_en`，按输入顺序填写每次点击占本句时长的比例。录音速度不同，两种语言分别标记。

[examples.py](../tutorial/examples.py) 生成屏幕和讲义共用的配置。可用以下命令在临时目录分别测试 16 份配置和环境变量方案。把路径换成编译好的 CLI。第二条用回环服务复核 Go 请求头。

```sh
uv run --project tutorial --frozen python tutorial/capture/check_examples.py --cli /path/to/cyberhand
uv run --project tutorial --frozen python tutorial/capture/check_header.py /path/to/cyberhand
```

重新录制浮窗时，先运行 `uv run --project tutorial --frozen python tutorial/capture/record.py --prepare-reply`。它只编译测试入口，输出的路径可直接传给 `reply.py --test`。模型或首条消息有变化时，请先更换两种语言的回复，再运行完整取景。取景会在保存后重新读取模型，核对输入、输出、工具和默认选择。画面验证还会将每次点击的位置与原生按钮范围比对。

本集用独立的 Ollama 服务和 `qwen3.5:4b` 录制[两种语言的回复](../tutorial/assets/replies.json)。两次都是先单独调用 `show` 显示文字，再用独立的 `handoff` 结束任务。中文显示「已连接」，英文显示「Connected.」。[命令行回复](../tutorial/assets/terminal.json)只保留模型全名、命令和返回的 `message`。只要求小模型「回复 OK」时，它有时会补上问候语。这里明确要求它用 `handoff` 返回 OK。

修改命令行示例后用 `reply.py --cli` 重新录制，核对 `tutorial/.build/terminal.json` 后替换 `tutorial/assets/terminal.json`。改本地模型还要重录两张浮窗卡片。取景中断、只拍了 `--test` 的两条路线，或拍完后改了表单、提示词和回复，打包程序会要求重新完整取景。

## 署名和复用

配音由 AI 合成并剪辑，采用 KdaiP 的 [BertVITS2pp](https://github.com/KdaiP/BertVITS2pp) 和[曼波权重](https://huggingface.co/KdaiP/BertVITS2pp_finetuned)。权重及本工程分发的[配音素材](../tutorial/assets/narration/README.md)使用 [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/)。公开时保留来源和 AI 合成说明，标明改动，遵守非商业及相同方式共享条件。商业发布前请取得相应授权或换用已获授权的配音。

[字体目录](../tutorial/assets/fonts/)保留 Inter、Noto Sans SC、JetBrains Mono 的 SIL OFL 1.1 许可。背景乐和界面音效由 [mix.py](../tutorial/mix.py) 合成。程序代码按仓库的 [MIT 许可](../LICENSE)发布。

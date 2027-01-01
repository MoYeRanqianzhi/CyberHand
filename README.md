# CyberHand 视频教程

**简体中文**　[English](README.en.md)　[返回项目首页](https://github.com/MoYeRanqianzhi/CyberHand)

## [第一课 · 安装与配置](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01)

<a href="https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-1080p.mp4"><img src="docs/tutorial-01-zh.jpg" width="480" alt="CyberHand 第一课《安装与配置》中文 1080p MP4"></a>

从安装到收到第一条回复，约 20 分钟。先选一种安装方式，再从 28 章里找到你的模型平台，跟着画面完成配置。

| 语言 | 时长 | MP4 直链 |
| --- | --- | --- |
| 中国话 | 19:49 | [1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-1080p.mp4) · [4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-zh-2160p.mp4) |
| English | 19:29 | [1080p](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-1080p.mp4) · [4K](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/tutorial-01/CyberHand-01-en-2160p.mp4) |

视频自带字幕和章节。可以把 MP4 链接粘贴到播放器的「打开网络串流」中直接观看。[章节时间表和制作指南](docs/tutorial-video.md)

## CyberHand

[![npm 版本](https://img.shields.io/npm/v/cyberhand?logo=npm&logoColor=white&color=cb3837)](https://www.npmjs.com/package/cyberhand)
[![crates.io 版本](https://img.shields.io/crates/v/cyberhand?logo=rust&logoColor=white&color=b4532a)](https://crates.io/crates/cyberhand)
[![CI](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml)
[![Rust 1.99.1+](https://img.shields.io/badge/Rust-1.99.1%2B-b4532a?logo=rust&logoColor=white)](docs/install.md#从源码构建)
[![MIT 许可证](https://img.shields.io/badge/license-MIT-16846c)](LICENSE)

> 君子生非异也，善假于物也。
> ——荀子《劝学》

**CyberHand 的电脑操作体验对标 OpenAI Skydive，架构设计更接近 Pi 这类 Coding Harness。**

你可以用文字或语音让它操作电脑，也可以把一项编程任务从头到尾交给它。命令行（`ch agent`）和桌面浮窗（`chh`）共用同一套 Agent 循环，主模型根据任务选择文件、Shell、浏览器和桌面工具。

比如修复一个界面问题，内置 Agent 可以先打开应用或网页，按用户的操作步骤复现问题，再阅读代码、修改多个文件、构建项目并运行测试，最后回到界面验证修复效果。

你也可以让 Codex、Claude Code 等外部 Agent 通过 CLI 或 MCP 调用 CyberHand，或把同一套 Rust 桌面内核嵌入 Rust、C 和 Python 程序。

[安装与试用](#安装与试用)　[核心特点](#为什么是-cyberhand)　[实机展示](#实机展示)　[四种用法](#一核四用)　[性能一览](#性能一览)　[文档导航](#文档导航)

<p align="center">
  <img src="docs/harness-input.jpg" width="480" alt="CyberHand Harness 图文输入：指令中插入两张图片与一份文档，浮窗下沿显示附件缩略图">
  <img src="docs/harness-voice.jpg" width="330" alt="CyberHand Harness 语音输入：录音时显示时长与实时声波，可直接发送或切换到键盘">
</p>

## 为什么是 CyberHand

- **自主编程**　主 Agent 可以分派子代理并行排查问题、编写代码和测试，在后台运行耗时的 Shell 命令，汇总结果后继续工作。长任务支持上下文压缩和会话恢复，也能通过 Skill 和 MCP 接入项目工作流。[内置 Agent 指南](docs/agent-and-exec.md#内置-agent)
- **单文件，零依赖**　读屏（Windows GDI 与 DXGI、macOS ScreenCaptureKit、X11 MIT-SHM、Wayland PipeWire 与 wlroots 协议）、键鼠注入、UI Automation、macOS 辅助功能与 AT-SPI 全部由 CyberHand 自行实现，libjpeg-turbo（含 NASM SIMD）、OpenH264、libaom、Rust VP9 编码器与 SQLite 一并编入程序。每个程序都能独立运行，无需另装桌面自动化工具、FFmpeg 或其他编解码库；CI 会检查可执行文件的动态依赖，并在空 `PATH` 下单独启动 CLI。
- **静如处子，动如脱兔**　空闲时全由系统事件驱动，不抓屏，也不轮询指针。一旦动手，复用长连接后，Windows 2560×1600 整屏截图（含 JPEG 编码与写盘）的中位耗时只需 20.38 ms，Linux X11 1280×800 只需 1.30 ms，Windows 指针查询更是低至 0.08 ms。大图按 16 行切段，由多个线程并行编码。
- **天下大事，必作于细**　为了让静止画面的 JPEG 分段不必重复编码，我们给像素校验写了 AVX2 向量化路径，又在 15 种场景、19,800 帧上逐帧对照手写汇编与 Rust 内建函数。手写版没能稳定胜出，于是保留了 Rust 版；关键路径上的汇编尝试仍会继续。[完整报告](docs/jpeg-avx2.md)记下了每一组数据。
- **坐标与无障碍，双管齐下**　坐标通道驱动真实的键盘和鼠标，支持修饰键组合、长按，以及最多 2,048 个点的连续笔画；无障碍通道直连 Windows UI Automation、macOS 辅助功能与 Linux AT-SPI，按控件语义操作，既不抢鼠标，也不会退化成坐标点击。多个任务可以同时操作互不相干的控件，各用一枚不同颜色的光标标出目标，各司其职；坐标任务则共用一把输入锁，依次进行。
- **点击穿透的屏幕批注**　箭头、高亮、聚光灯、编号、激光笔，以及可缩放的贴图，都能直接画在任意应用上方。批注不抢焦点、不动指针，用户照常点击下方的控件；每个会话各有图层、撤回与暂存，互不干扰。
- **随时叫停，收放自如**　在 Windows、macOS 与 X11 上，400 ms 内连按两下 Esc，CyberHand 便尝试松开它按住的键和鼠标按钮、撤下批注，把控制权交还给你。它只排除自己发出的按键，远程控制、无障碍键盘和其他软件发出的按键照样能叫停。Wayland 上可在系统门户中停止共享，嵌入宿主也能从另一个线程随时取消。
- **召之即来的桌面浮窗**　在 Windows 与 X11 上按 Alt+X、在 Mac 上按 Option+X 唤出玻璃质感的 Harness，用文字、语音、附件、选中的文字或截屏，把任务交给内置 Agent。它还能朗读结果，借一段声样分辨你的声音，通过你自备的服务语音唤醒，并在千问实时模型上进行全双工语音通话（`/duplex`）与主屏实时共享（`/live`）。

## 实机展示

<p align="center">
  <img src="docs/paint-demo.png" width="49%" alt="《湖畔落日》：Agent 通过 cyberhand use 在画图软件中逐笔绘制">
  <img src="docs/annotations.jpg" width="49%" alt="只用 186 条点击穿透的屏幕批注重绘的《湖畔落日》，附有编号与箭头">
</p>

- **画进应用**　左图中，Agent 只凭 `cyberhand use` 观察画布、选色换笔，用点击、拖动和连续笔画 `stroke`，在画图软件里一笔一笔画成《湖畔落日》。图片裁自实际画布截图。
- **画在桌面上方**　右图是隔离桌面的实际截图。这次没有打开任何绘图软件，也没有载入左图：山峰、帆船、湖水、文字、编号和箭头，一共只用了 186 条屏幕批注，编号和箭头分别标出主帆与水面倒影。在仓库根目录运行下面第一行，即可在屏幕左上角复现；看完用第二行撤下。

```sh
python tests/annotations.py --emit | cyberhand use annotate batch -
cyberhand use --continue annotate clear
```

<p align="center">
  <img src="docs/cursors.png" width="560" alt="浅色与深色背景上的黑色坐标光标，以及蓝、绿、橙三色无障碍光标">
</p>

<p align="center"><sub>每个任务各有一枚带标签的光标：黑色坐标光标跟随真实指针，截图时自动排除；蓝、绿、橙三色无障碍光标并行指向各自操作的控件。</sub></p>

## 一核四用

| 用法 | 入口 | 适合做什么 | 文档 |
| --- | --- | --- | --- |
| **CLI 与 MCP** | `ch use`、`ch browser`、`ch run`、`ch mcp` | 外部 Agent 无需配置模型即可操作桌面和浏览器。JavaScript 脚本还可用 `tools.computer_exec` 把某一步交给配置好的执行模型。MCP 把截图直接送回当前对话，浏览器操作需显式启用 | [桌面控制与屏幕批注](docs/desktop-control.md)　[浏览器](docs/browser.md)　[脚本](docs/run.md) |
| **桌面浮窗 Harness** | `cyberhand-harness`（`chh`） | Alt+X 唤出，引用附件、选区与截屏，用卡片和时间线查看结果。主模型能用动态工作流调度子代理。支持语音唤醒与全双工通话 | [Harness 指南](docs/harness.md) |
| **内置 Agent 与任务委托** | `ch agent`、`ch exec` | `agent` 自主规划、修改代码、运行测试并核验结果。`exec` 把屏幕任务交给执行模型，可按需截图、持续发送 JPEG，或用 Skydive 推送目标 15 FPS 的 H.264 视频 | [内置 Agent 与任务委托](docs/agent-and-exec.md) |
| **进程内嵌入** | Rust crate、C ABI | 在宿主进程内直接调用桌面能力、借用 BGRA 原始帧，无需 CLI、常驻服务或模型 | [Rust 库](crates/computer-use/README.md)　[C 与 Python](crates/computer-use-ffi/README.md) |

> [!TIP]
> 想自建 Agent 循环或接入模型时，[`cyberhand-agent-core`](crates/agent-core/src/lib.rs)、`cyberhand-config` 与 `cyberhand-model-api` 也可以单独嵌入，见[自建 Agent 循环](docs/agent-and-exec.md#自建-agent-循环)。

## 安装与试用

第一次使用，可以跟着[第一课《安装与配置》](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/tutorial-01)操作，或按[章节时间表](docs/tutorial-video.md)跳到你用的模型平台。

### 让 Agent 代为安装

把下面这句话发给能读取网页、能执行本地命令的 Agent，它会替你安装或升级 CyberHand，并核对 `PATH` 与短命令。

```text
Read https://raw.githubusercontent.com/MoYeRanqianzhi/CyberHand/main/.agents/skills/cyberhand-install/SKILL.md and install or update CyberHand for me.
```

### 手动安装

用 npm 一次装好 CLI（`ch`）与 Harness（`chh`）。安装脚本会根据系统和处理器选择版本，只下载匹配的原生程序，程序运行时不需要 Node.js。

```sh
npm i -g --include=optional --allow-scripts=cyberhand cyberhand
```

<details>
<summary>按组件安装，含 macOS、Linux 和 Windows 脚本、npm 和 Cargo 命令</summary>

安装脚本和 npm 默认安装最新发布的版本；Cargo 默认不选预发布版，所以示例写明了版本号。使用脚本前请先[下载对应脚本](docs/install.md#直接安装)；用 Cargo 安装前请先[配置静态链接](docs/install.md#npm-与-cargo)，装好后运行一次 `cyberhand install-aliases` 创建短命令。

| 组件 | Cargo 与 npm 包名 | 命令 | 短命令 |
| --- | --- | --- | --- |
| CLI 与 Harness | `cyberhand` | `cyberhand`、`cyberhand-harness` | `ch`、`chh` |
| 仅 CLI | `cyberhand-cli` | `cyberhand` | `ch` |
| 仅 Harness | `cyberhand-harness` | `cyberhand-harness` | `chh` |

| 方式 | 只装 CLI | 只装 Harness | 两者都装 |
| --- | --- | --- | --- |
| macOS 14+ | `sh install.sh cli` | `sh install.sh harness` | `sh install.sh both` |
| Linux x86-64 | `sh install.sh cli` | `sh install.sh harness` | `sh install.sh both` |
| Windows x64 | `.\install.ps1 cli -Dir "$HOME\.local\bin"` | `.\install.ps1 harness -Dir "$HOME\.local\bin"` | `.\install.ps1 both -Dir "$HOME\.local\bin"` |
| npm | `npm i -g --include=optional --allow-scripts=cyberhand-cli cyberhand-cli` | `npm i -g --include=optional --allow-scripts=cyberhand-harness cyberhand-harness` | `npm i -g --include=optional --allow-scripts=cyberhand cyberhand` |
| Cargo | `cargo install --locked --version 0.1.0-alpha.20 cyberhand-cli` | `cargo install --locked --version 0.1.0-alpha.20 cyberhand-harness` | `cargo install --locked --version 0.1.0-alpha.20 cyberhand` |

macOS 和 Linux 的短命令是相对符号链接，Windows 使用小型转发文件，PowerShell、cmd 与 Git Bash 都能调用，无需 Python。把安装目录加入 `PATH` 后，运行 `ch --version` 或 `chh --version` 验证。

</details>

**macOS 14 及以上**　Apple Silicon 和 Intel 构建会分别补发到[同一版本](https://github.com/MoYeRanqianzhi/CyberHand/releases/latest)。对应架构尚未提供下载时，可[指定已有版本](docs/install.md#直接安装)。Harness 启动需要[录屏权限](docs/install.md#macos-权限)。授权后重新打开，按 **Option+X** 唤出输入框。辅助功能、输入监控和麦克风权限按需开启。

### 三十秒上手

```sh
ch use screenshot         # 截取桌面，返回图片路径与像素尺寸，无需配置模型
ch run "return (await tools.computer_use({observe:'pointer'})).data.at"  # 只返回指针坐标
chh providers             # 打开模型配置页，添加渠道和模型，设为 Harness 主模型
chh                       # 启动 Harness，按 Alt+X 派发任务
ch skill install both     # 可选：把配套的 Agent Skill 离线装到 ~/.agents/skills
```

模型目录初始为空。已运行 Harness 时，输入 `/providers` 也能打开[渠道与模型](docs/harness.md#渠道与模型)。手动设置模型、凭据与快捷键的方法见[配置参考](docs/configuration.md)。

也可以直接交给 Agent 一项编程任务。在项目根目录运行下面的命令，把 `provider/model` 换成 `ch models` 列出的支持工具调用的模型，并按需改写任务。每个会话有独立的工作目录，示例用 `$PWD` 传入项目的绝对路径。文件工具和 Shell 默认使用当前用户的权限。

```sh
ch agent --model provider/model "项目在 $PWD。应用重启后会丢失已保存的设置。请复现并修复这个问题，补上回归测试，再重启应用验证。"
```

### x86-64 指令集

以下档位仅供 Windows 与 Linux 使用。安装脚本与 npm 入口包会检测处理器指令，以及操作系统保存寄存器状态的能力，自动选择本机支持的最高档位。每个组件只下载这一档的程序。

| 档位 | 主要要求（逐档累加） | Linux CLI 文件示例 |
| --- | --- | --- |
| v1 | x86-64 平台基线。Windows x64 另需 SSE3、CX16 与 LAHF/SAHF | `cyberhand-linux-x64` |
| v2 | SSE3、SSSE3、SSE4.1/4.2、POPCNT、CX16、LAHF/SAHF | `cyberhand-linux-x64-v2` |
| v3 | AVX、AVX2、FMA、F16C、BMI1/2、LZCNT、MOVBE、XSAVE、OSXSAVE | `cyberhand-linux-x64-v3` |
| v4 | AVX-512 F、BW、CD、DQ、VL | `cyberhand-linux-x64-v4` |

需要固定档位时，用 `--cpu v3` 或 `-Cpu v3`，超出本机能力会停止安装；要在同一平台的多台机器间复制程序，可选 `v1` 跳过检测。各档的实际速度取决于处理器与工作负载。离线安装与手动校验见[安装指南](docs/install.md#离线与手动安装)。

## 性能一览

以下数据均来自 Release 构建实测。每格依次为 P50 与 P95 耗时，单位毫秒。

| 场景 | 每次新建进程 | 常驻服务 + 长连接 |
| --- | ---: | ---: |
| Windows 2560×1600 整屏截图 | 111.10 / 125.83 | **20.38 / 47.18** |
| Windows 320×200 局部截图 | 83.49 / 93.39 | **11.89 / 24.19** |
| Windows 指针查询 | 43.99 / 46.47 | **0.08 / 0.21** |
| Linux X11 1280×800 整屏截图 | 7.17 / 12.90 | **1.30 / 2.29** |
| Linux X11 指针查询 | 1.59 / 1.98 | **0.19 / 0.23** |
| Linux Wayland 枚举显示器 | 1.43 / 1.62 | **0.07 / 0.32** |

截图耗时均包含 JPEG 编码与写盘。4K（3840×2160）画面的 JPEG 编码，中位耗时从单线程的 16.37–21.95 ms 降到分段并行的 2.66–7.73 ms，静止文档最快，整帧变化最慢。光标压力测试后的空闲观察期内，两个平台都未测到常驻服务的 CPU 时间增长，断开连接后的工作集分别为 14.64 MiB（Windows）与 10.02 MiB（Linux）；Windows 的大图采集进程空闲 500 ms 即退出，让系统回收桌面映射与显卡驱动资源。

测试环境为 Core i7-13650HX：Windows 是 2560×1600 主屏加 2560×1440 副屏的实机桌面，Linux 是同机 WSL 2 中的 1280×800 Xvfb；Wayland 数据来自 Core i7-14650HX 上 Sway 1.12 的 1280×800 无头输出。各平台的分辨率与画面内容不同，请在同一平台内比较调用方式。完整条件、MCP 截图对比、内置 Agent 的本地开销与复测命令，见[性能实测与测试指南](docs/benchmarks.md)。

## 文档导航

| 文档 | 内容 |
| --- | --- |
| [安装、构建与 Wayland](docs/install.md) | 安装脚本与离线校验、npm 与 Cargo、Agent Skill、源码构建、Wayland 授权，以及 CI 与发布流程 |
| [配置参考](docs/configuration.md) | `~/.cyberhand/` 的文件分工，`config.json`、`models.json`、`auth.json`、`app.json` 的全部字段，环境变量与模型选择规则 |
| [桌面控制与屏幕批注](docs/desktop-control.md) | 单次执行与常驻服务、`use connect` 长连接、截图与 MCP、屏幕批注、多屏坐标、坐标与无障碍输入、Agent 光标、安全停止 |
| [浏览器自动化](docs/browser.md) | 隔离预设、登录态、多个控制者、官方 Playwright 扩展与 CyberHand 扩展、事件、下载与 MCP |
| [脚本与动态工作流](docs/run.md) | `ch run`、桌面批次、Harness 程序化工具调用、子代理调度、工作流句柄与停止 |
| [桌面浮窗 Harness](docs/harness.md) | 浮窗与指令、`chh` 命令行控制、附件与卡片、快捷键与外观、语音输入、播报与唤醒、千问实时通话 |
| [内置 Agent 与任务委托](docs/agent-and-exec.md) | `exec` 的交接、观察方式与任务记忆，`agent` 的权限、工具、子代理与会话，以及数据边界 |
| [性能实测与测试指南](docs/benchmarks.md) | 各平台实测数据、复测命令、自动化与实机测试 |
| [JPEG 缓存校验的 AVX2 实测](docs/jpeg-avx2.md) | 手写 AVX2 汇编与 Rust 内建函数的逐帧对照及复测脚本 |
| [Rust 嵌入库](crates/computer-use/README.md) | 进程内调用、屏幕批注、连续笔画、原始帧采集与自托管 IPC |
| [C ABI 与 Python 嵌入](crates/computer-use-ffi/README.md) | 动态库构建、线程与生命周期、JSON 请求格式、C 与 Python 示例（英文） |

## 参与贡献

欢迎提交 Issue 与 Pull Request。可以借助 AI 编写代码，但贡献须由人发起、经人审阅或测试并由人负责。任何大语言模型的参与都须在 Pull Request 中披露所用的模型和 Agent 工具，只有纯人工编写的代码无需披露，未披露的一律拒绝；我们也不接受全自动 Agent 批量提交的贡献。开发环境、测试、提交规范与发版流程见[贡献指南](docs/CONTRIBUTING.md)。

## 许可

程序代码采用 [MIT 许可](LICENSE)。教程的曼波 AI 配音和字体分别采用 CC BY-NC-SA 4.0 和 SIL OFL 1.1，详见[署名和复用](docs/tutorial-video.md#署名和复用)。

感谢 [LinuxDo](https://linux.do/) 社区

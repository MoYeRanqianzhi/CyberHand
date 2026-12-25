# CyberHand

[![npm 预发布版本](https://img.shields.io/npm/v/cyberhand/next?logo=npm&logoColor=white&color=cb3837)](https://www.npmjs.com/package/cyberhand)
[![crates.io 版本](https://img.shields.io/crates/v/cyberhand?logo=rust&logoColor=white&color=b4532a)](https://crates.io/crates/cyberhand)
[![CI](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml)
[![Rust 1.95+](https://img.shields.io/badge/Rust-1.95%2B-b4532a?logo=rust&logoColor=white)](#从源码构建)
[![MIT 许可证](https://img.shields.io/badge/license-MIT-16846c)](LICENSE)

**CyberHand 是为 AI Agent 打造的高性能电脑操作引擎。** 已有 Agent 可以调用 CLI，通过 Rust 或 C 接口直接嵌入桌面核心。你也可以按 **Alt+X** 唤出桌面浮窗，用文字、语音或附件把任务交给内置 Agent。

[安装 CyberHand](#安装与试用)　[安装 Skill](#给其他-agent-使用的-skill)　[使用方式](#选择使用方式)　[桌面浮窗](#cyberhand-harness)　[Rust 嵌入](crates/computer-use/README.md#进程内调用)　[C 和 Python 嵌入](crates/computer-use-ffi/README.md)　[实机绘画](#实机示例)　[性能实测](#性能实测)

<p align="center">
  <img src="docs/harness-input.jpg" width="480" alt="CyberHand Harness 图文输入，指令中插入两张图片和一份文档，浮窗下沿显示附件缩略图">
  <img src="docs/harness-voice.jpg" width="330" alt="CyberHand Harness 语音输入，录音时显示时长和实时声波，可切换到键盘或直接发送">
</p>

- **极简部署，功能齐全**　一个 CLI 可执行文件就能截图、操作键鼠和无障碍控件。接入模型后，还能委托任务、调度子代理、使用 MCP 和 Skill。
- **低延迟读屏**　[双屏实测](#直接控制与常驻服务)中，从逐次启动 CLI 改为复用长连接，2560 × 1600 主屏截图的中位耗时从 111.10 ms 降至 **20.38 ms**，含 JPEG 编码和写盘。
- **为了极致性能，我们不惜手写汇编。** x86-64 上的 JPEG 编码由 libjpeg-turbo 的 NASM 汇编加速。为了加快连续截图时的像素比对，我们在 [15 种场景下逐帧对比](docs/jpeg-avx2.md)了手写汇编和 Rust AVX2，最终保留了 Rust 版。虽然手写版未能稳定胜出，但是我们仍会不断尝试用汇编优化关键路径，进一步缩短每一帧的处理时间。
- **多 Agent 并行操作**　不同任务可同时操作独立的无障碍控件，用[不同颜色的光标](#agent-光标)标出各自的目标。坐标任务共用输入锁。[停止方式](#停止操作)随桌面环境而异。
- **屏幕批注**　用[箭头、文字、激光笔和贴图](#屏幕批注)在屏幕上解释操作。点击可穿透到原应用，每个 Agent 独立管理图层和撤回记录。
- **语音唤醒**　为 Harness 配置[唤醒服务](#语音播报和语音唤醒)后，浮窗收起时也能用声音唤出。原声模式可接入话轮判断，在你说完后自动提交。还可让 Agent 朗读结果。

## 安装与试用

**从旧版升级**时，请先检查[语言模型的 `api` 名称](#自定义模型目录)和[专用语音模型的协议](#选择转写和播报模型)。旧的 `api` 名称会报错，`type` 字段保持不变。

### 通过 Agent 安装

把下面这句话发给能读取网页并执行本地命令的 Agent，让它帮你安装或更新 CyberHand。

```text
Read https://raw.githubusercontent.com/MoYeRanqianzhi/CyberHand/v0.1.0-alpha.12/.agents/skills/cyberhand-install/SKILL.md and install or update CyberHand for me.
```

### 手动安装

用 npm 同时安装 CLI 和桌面浮窗 Harness。`@next` 跟随预发布版。

```sh
npm i -g --include=optional --allow-scripts=cyberhand cyberhand@next
```

<details>
<summary>按组件安装，查看 npm、Cargo 和下载脚本命令</summary>

下载脚本和 Cargo 示例固定到 `v0.1.0-alpha.12`。npm 入口包的 `0.0.0-alpha.0` 只提供文档。

| 组件 | Cargo 和 npm 包名 | 命令 | 短命令 |
| --- | --- | --- | --- |
| CLI + Harness | `cyberhand` | `cyberhand`、`cyberhand-harness` | `ch`、`chh` |
| CLI | `cyberhand-cli` | `cyberhand` | `ch` |
| Harness | `cyberhand-harness` | `cyberhand-harness` | `chh` |

Linux 的短命令使用相对符号链接。Windows 使用小型转发文件，支持 PowerShell、cmd 和 Git Bash，无需 Python。将安装目录加入 `PATH`，运行 `ch --version` 或 `chh --version` 验证。

下表任选一条命令。使用脚本前先[下载对应脚本](#直接安装)。用 Cargo 安装时，先[设置编译环境](#npm-和-cargo)，安装后再创建短命令。

| 方式 | 只装 CLI | 只装 Harness | 两者都装 |
| --- | --- | --- | --- |
| Linux x86-64 | `sh install.sh cli --version v0.1.0-alpha.12` | `sh install.sh harness --version v0.1.0-alpha.12` | `sh install.sh both --version v0.1.0-alpha.12` |
| Windows x64 | `.\install.ps1 cli -Version v0.1.0-alpha.12 -Dir "$HOME\.local\bin"` | `.\install.ps1 harness -Version v0.1.0-alpha.12 -Dir "$HOME\.local\bin"` | `.\install.ps1 both -Version v0.1.0-alpha.12 -Dir "$HOME\.local\bin"` |
| npm | `npm i -g --include=optional --allow-scripts=cyberhand-cli cyberhand-cli@next` | `npm i -g --include=optional --allow-scripts=cyberhand-harness cyberhand-harness@next` | `npm i -g --include=optional --allow-scripts=cyberhand cyberhand@next` |
| Cargo | `cargo install --locked --version 0.1.0-alpha.12 cyberhand-cli` | `cargo install --locked --version 0.1.0-alpha.12 cyberhand-harness` | `cargo install --locked --version 0.1.0-alpha.12 cyberhand` |

</details>

运行 `ch use screenshot` 截取桌面并查看图片路径，无需配置模型。运行 `chh` 打开浮窗，配置模型后即可[发送第一个任务](#第一个任务)。

### 给其他 Agent 使用的 Skill

这一步可选。CLI 和 Harness 都内置了与程序版本匹配的两份使用指南。用下面的命令将它们离线安装到 `~/.agents/skills`。只装了 Harness 时，用 `chh skill install both`。

```sh
ch skill install both
```

| 英文 Skill | 用途 | 单独安装 |
| --- | --- | --- |
| [`cyberhand-cli`](.agents/skills/cyberhand-cli/SKILL.md) | 操作桌面、使用常驻服务、委托任务、配置模型 | `ch skill install cli` |
| [`cyberhand-harness`](.agents/skills/cyberhand-harness/SKILL.md) | 控制浮窗、会话、附件、语音和快捷键 | `chh skill install harness` |
| [`cyberhand-install`](.agents/skills/cyberhand-install/SKILL.md) | 安装或升级程序，检查 `PATH` 和短命令冲突 | 复制单个 `SKILL.md`，详见下方 |

<details>
<summary>独立安装 Skill、自定义目录或固定项目版本</summary>

三份 Skill 均以 MIT 许可开源。运行 CyberHand 无需安装 Skill。Harness 主模型可以按需读取 `builtin://cyberhand-harness/SKILL.md`，优先使用同名本地版本。详见[搜索、MCP 和 Skill](#搜索mcp-和-skill)。

**自定义安装目录**　`ch skill install both --dir ./my-skills` 将两份使用指南装入指定的父目录。省略 `both` 同样安装两份。重复安装相同内容会保留原文件，遇到本地修改会停止并提示备份。

**只安装使用指南**　还没安装 CyberHand 时，可用 npm 的 `skills` 工具从指定版本安装到 `~/.agents/skills`。只需要一份时，在 `--skill` 后保留对应名称。

```sh
npx skills add https://github.com/MoYeRanqianzhi/CyberHand/tree/v0.1.0-alpha.12/.agents/skills --skill cyberhand-cli cyberhand-harness -g -a universal
```

**安装 `cyberhand-install`**　将 [`SKILL.md`](.agents/skills/cyberhand-install/SKILL.md) 保存到 `~/.agents/skills/cyberhand-install/SKILL.md`，或在仓库根目录执行以下命令。

```sh
npx skills add ./.agents/skills --skill cyberhand-install -g -a universal
```

装好后可对 Agent 说「`$cyberhand-install` 只安装 CLI，验证 `cyberhand` 和 `ch`」。如果手动复制 `cyberhand-cli` 或 `cyberhand-harness`，请保留各自的完整目录和参考资料。

**为项目固定版本**　在项目根目录执行下列命令，将 npm 文档预览包中的 Skill 同步到项目的 `.agents/skills`。这组命令只安装文档和管理工具。

```sh
npm install -D --save-exact --ignore-scripts skills@1.11.0 cyberhand-cli@0.0.0-alpha.0 cyberhand-harness@0.0.0-alpha.0
npx skills sync -a universal -y
```

</details>

## 选择使用方式

| 命令 | 用途 |
| --- | --- |
| `cyberhand use screenshot` | [直接控制](#单次操作与常驻服务)，无需模型。截图后返回文件路径和尺寸 |
| `cyberhand use annotate --help` | [在桌面上批注](#屏幕批注)，无需移动鼠标或修改画布 |
| `cyberhand models` | 离线查看模型、输入与输出能力和可选的推理强度 |
| `cyberhand exec "找出当前文档的交付日期"` | [委托执行模型](#把任务交出去再接手)操作电脑，支持按需截图、连续 JPEG 和 Skydive 实时视频 |
| `cyberhand agent "核对未发货数量并生成报告" "@订单.csv"` | 由[内置 Agent](#内置-agent)规划、调用工具、分派子任务并验证结果 |
| `cyberhand-harness` | 启动[桌面浮窗](#cyberhand-harness)，在同一会话里发任务、回答问题和查看结果 |

`cyberhand run` 预留给脚本和预先编排的多步操作，当前版本尚未开放。

**嵌入 Rust 项目**时，可直接使用 [`cyberhand-computer-use`](crates/computer-use/README.md) 在进程内采集画面、操作桌面、显示光标与标签、管理会话，无需安装 CLI、启动后台服务或配置模型。

**嵌入其他语言**时，可单独构建 [C 动态库与头文件](crates/computer-use-ffi/README.md)，用 [C](crates/computer-use-ffi/examples/capture.c) 或 [Python ctypes](crates/computer-use-ffi/examples/capture.py) 调用。操作返回 JSON 回执和可选的 JPEG 字节，连续采集可直接借用 BGRA 帧。用户停止和宿主取消有独立状态码。CLI 不依赖该动态库。

需要自行实现 Agent 时，可以单独使用 [cyberhand-agent-core](crates/agent-core/src/lib.rs)。它负责逐轮请求模型、关联工具调用和结果、管理上下文预算。宿主通过 `Runtime` 提供观察、执行工具、检查取消并保存摘要。`Runtime::respond` 接收一轮的全部调用。宿主可以用 `schedule` 指定并发上限和两个操作之间的冲突条件，按模型发出调用的顺序取回结果。[纯文字宿主示例](crates/agent-core/tests/loop.rs) 无需桌面环境。`agent` 和 HTTP 模式下的 `exec` 复用同一套循环，各自定义工具和上下文。

## 实机示例

![湖畔落日，雪山和松林环绕湖面，一艘帆船驶过夕阳的倒影](docs/paint-demo.png)

《湖畔落日》由 Agent 通过 `cyberhand use` 在画图软件里逐笔绘制。Agent 根据截图选取颜色和工具，用点击、拖动和连续笔画完成画面。上图裁自实际画布截图。

![只用屏幕批注重绘的湖畔落日，编号和箭头分别标出主帆与水面倒影](docs/annotations.jpg)

同一场景也可以直接画在桌面上方。第二张图来自隔离桌面的实际截图，山峰、帆船、湖水、文字、编号和箭头共用了 **186 条批注**。复现时无需打开画图软件，也没有载入第一张图。运行 `python tests/annotations.py --emit | cyberhand use annotate batch -` 可在屏幕左上角重绘，完成后用 `cyberhand use --continue annotate clear` 撤下。

## 安装选项与源码构建

### 直接安装

从 [GitHub Releases](https://github.com/MoYeRanqianzhi/CyberHand/releases) 下载对应脚本并查看内容。省略版本时脚本查找最新稳定版。安装预发布版请保留下方的版本参数。选择 `cli` 或 `harness` 时只下载对应程序。脚本核对 SHA-256 和版本后，将程序和短命令放在同一目录。它不会修改 `PATH` 或自动安装 Skill。

| 平台 | 默认安装目录 | 自定义目录 | CLI 基线文件 | Harness 基线文件 |
| --- | --- | --- | --- | --- |
| Windows x64 | `%USERPROFILE%\.local\bin` | `-Dir "$HOME\bin"` | `cyberhand-windows-x64.exe` | `cyberhand-harness-windows-x64.exe` |
| Linux x86-64（glibc） | `~/.local/bin` | `--dir "$HOME/bin"` | `cyberhand-linux-x64` | `cyberhand-harness-linux-x64` |

```sh
curl -fsSL https://github.com/MoYeRanqianzhi/CyberHand/releases/download/v0.1.0-alpha.12/install.sh -o install.sh
sh install.sh both --version v0.1.0-alpha.12
```

```powershell
Invoke-WebRequest https://github.com/MoYeRanqianzhi/CyberHand/releases/download/v0.1.0-alpha.12/install.ps1 -OutFile install.ps1
.\install.ps1 both -Version v0.1.0-alpha.12 -Dir "$HOME\.local\bin"
```

指定版本用 `--version v0.1.0` 或 `-Version v0.1.0`，将示例版本换成已发布的标签。升级已有程序时加 `--force` 或 `-Force`，遇到其他同名短命令仍会停止。

### x86-64 指令集

安装脚本和 npm 入口包会检测处理器指令及操作系统保存寄存器状态的能力，自动选择支持的最高档。每个组件只下载这一档的程序。脚本先验证检测器的 SHA-256，在临时目录运行它，安装后只保留所选程序和别名。

| 档位 | 主要要求（逐档累加） | Linux CLI 文件示例 |
| --- | --- | --- |
| v1 | x86-64 平台基线。Windows x64 还要求 SSE3、CX16 和 LAHF/SAHF | `cyberhand-linux-x64` |
| v2 | SSE3、SSSE3、SSE4.1/4.2、POPCNT、CX16、LAHF/SAHF | `cyberhand-linux-x64-v2` |
| v3 | AVX、AVX2、FMA、F16C、BMI1/2、LZCNT、MOVBE、XSAVE、OSXSAVE | `cyberhand-linux-x64-v3` |
| v4 | AVX-512 F、BW、CD、DQ、VL | `cyberhand-linux-x64-v4` |

需要固定档位时，用 `sh install.sh cli --cpu v3` 或 `.\install.ps1 cli -Cpu v3`。超出本机能力会停止安装。Windows 的档位后缀放在 `.exe` 前，例如 `cyberhand-harness-windows-x64-v3.exe`。在同一平台的不同机器间复制程序时，可以选 `v1` 跳过检测。各档的实际速度取决于处理器和工作负载。

离线安装时将同一版本的 `SHA256SUMS` 和所选程序放在一个目录，指定版本并加 `--from 目录` 或 `-From 目录`。自动选档还需同版本的 `cyberhand-cpu-linux-x64` 或 `cyberhand-cpu-windows-x64.exe`。离线目录没有检测器时默认选 v1。

手动下载时，Windows 用 `Get-FileHash .\cyberhand*-windows-x64*.exe -Algorithm SHA256` 与清单逐项比对。Linux 用 `sha256sum --check --ignore-missing SHA256SUMS` 确认所选文件均显示 `OK`，再用 `chmod +x` 给它们执行权限。校验后将所选程序改名为 `cyberhand` 或 `cyberhand-harness`，Windows 保留 `.exe`。将程序放到 `PATH` 中的同一目录，运行下文的 `install-aliases` 建立短命令。

每个程序都可独立运行，无需安装桌面自动化工具、FFmpeg 或额外的编解码库。Linux 预编译程序在 Ubuntu 22.04 上构建，旧系统若缺少对应的 glibc 版本，可以从源码构建。

### npm 和 Cargo

两个组件都需要时，安装 `cyberhand` 即可。合装包和独立包提供相同的命令，在同一目录中任选一种。更新时沿用原来的包名。

使用 npm 时，`--include=optional` 保留本机的 CPU 检测包，`--allow-scripts` 允许所选入口包在安装时通过 npm 获取同版本的程序并校验 SHA-256。合装包只检测一次，两个程序使用同一档位。检测器没有公共命令，启动程序无需 Node.js。`@next` 跟随预发布版，固定此版本可改用 `@0.1.0-alpha.12`。

确认目标机器支持相应档位后，也可直接安装[对应的程序包](#持续集成与发布)，例如 `npm i -g --ignore-scripts cyberhand-cli-linux-x64-gnu-v3@next`。这种方式不运行安装脚本，会跳过 CPU 检测。入口包和程序包提供相同的长短命令，每个组件任选一种安装。

Cargo 需要[原生构建工具](#从源码构建)。从注册表安装时，Cargo 不读取本仓库的 `.cargo/config.toml`。为了静态链接运行库，在专用终端先设置下列平台变量，再执行[手动安装](#手动安装)表中的 Cargo 命令。

```sh
# Linux x86-64 GNU
export CXXSTDLIB_x86_64_unknown_linux_gnu=''
export RUSTFLAGS='-C link-arg=-l:libstdc++.a'
```

```powershell
# Windows x64 MSVC
$env:RUSTFLAGS = '-C target-feature=+crt-static'
```

只在编译机器上使用时，可以在上述 `RUSTFLAGS` 末尾追加 ` -C target-cpu=native`，保留原有静态链接选项。若要跨机器部署，按目标机器的能力选择预编译档位。

Cargo 只安装正式命令。装好后运行一次 `cyberhand install-aliases`，它会为同目录中已安装的组件建立短命令。只装 Harness 时运行 `cyberhand-harness install-aliases`，在 PowerShell 中可接 `| Out-Host` 等待图形程序输出。新增组件后再执行一次即可。卸载 Cargo 包后，同目录中手动创建的短命令可单独移除。

### 从源码构建

在仓库根目录使用 Rust 1.95 或更高版本构建。准备好目标平台的 C、C++ 工具链和 CMake。x86 和 x86-64 还必须安装 NASM 并将它加入 `PATH`，用于编译 JPEG 的 SIMD 路径。libjpeg-turbo、OpenH264 和 SQLite 均随 CLI 编译，运行时无需这些构建工具。

- Windows 使用 Visual Studio 的 C++ 桌面开发工具和配套 CMake。CI 和发布包保留 `x86_64-pc-windows-msvc` 目标和静态 C 运行库，原生 C/C++ 代码用 `clang-cl` 编译，JPEG 使用 Ninja 和 NASM。参见[复现 Clang 构建和宿主链接设置](crates/computer-use/README.md)。本机也可使用 MSVC 的 `cl.exe`，若 `PATH` 中的 CMake 无法识别当前 Visual Studio，可将 `CMAKE` 指向配套的 `cmake.exe`。
- Linux x86-64 GNU 构建需要提供静态 `libstdc++.a` 的 C++ 工具链。CI 和发布包用 Clang 编译原生代码。在 Ubuntu 上可安装 `build-essential clang cmake nasm`，再用 `CC=clang CXX=clang++ cargo build --release --locked --target-dir target/clang-release --bin cyberhand` 复现。CLI 内置 X11、Wayland、D-Bus 和 PipeWire 协议客户端。

平台后端和链接选项按编译目标选择。Cargo 保持同一套源码包。默认构建的 x86-64 视频颜色转换在运行时检测 AVX2，缺少该指令集时使用标量路径。预编译发行版对 Rust 和原生 C/C++ 代码使用同一档 CPU 目标，不依赖构建机的具体型号。

在源码根目录运行以下命令，将两个程序安装到 Cargo 的 bin 目录并创建短命令。只装 CLI 时将 `crates/bundle` 换成 `.`。只装 Harness 时换成 `crates/harness`，再运行 `cyberhand-harness install-aliases`。

```sh
cargo install --locked --path crates/bundle --target-dir target
cyberhand install-aliases
```

只构建两个程序时用 `cargo build --release --locked -p cyberhand`。合装包和独立包的二进制目标同名，构建工作区时用 `cargo build --workspace --exclude cyberhand`，避免输出文件冲突。

在精简的 Wayland 桌面上，如果系统没有 `libwayland-client.so.0`，请用 `cargo build --release --locked -p cyberhand-cli --bin cyberhand` 单独构建 CLI。这样会使用内置的 Rust Wayland 客户端。与 Harness 在同一次 Cargo 调用中构建时，Cargo 会合并依赖特性，CLI 访问 Wayland 时也会加载这套系统库。

仓库的 `release` 配置使用优化级别 3、完整 LTO 和单个代码生成单元，关闭增量编译并剥离符号。完整 LTO 会增加链接时间和构建时的内存占用。保留栈展开，让输入和光标的清理逻辑有机会在发生 panic 时运行。外部项目嵌入核心库时，发布配置由宿主工作区决定。

下面以 PowerShell 为例，Linux 可将可执行文件路径改为 `./target/release/cyberhand`。

```powershell
cargo build --release --locked
$ch = ".\target\release\cyberhand.exe"
& $ch use --help
$shot = & $ch use screenshot | ConvertFrom-Json
$shot | Select-Object session, path, width, height
& $ch use --session $shot.session wait 200
```

`use` 不需要模型配置。坐标以物理像素为单位。如果调用方展示的是缩略图，应将坐标按原图宽高换算后再操作。

| 用途 | 额外依赖 |
| --- | --- |
| Windows 坐标操作 | 交互式 Windows 桌面，目标程序需允许当前进程输入 |
| Linux X11 | XTEST。停止快捷键使用 XInput 2.1，光标使用 SHAPE 和 XFixes 4 |
| Linux Wayland | 见[在 Wayland 上试用](#在-wayland-上试用)。可使用 GNOME、KDE 的桌面门户和 PipeWire，或 wlroots 合成器提供的原生协议 |
| 无障碍操作 | Windows 使用系统 UI Automation。Linux 需要桌面会话的 AT-SPI 服务与用户会话总线，X11 的快捷键监听还需要 XInput 2.1 和 XFixes。目标应用须暴露对应控件和操作 |
| Skydive | 进程内采集和 H.264 编码。所选屏幕长边最多 3840 像素、短边最多 2160 像素。奇数尺寸只在右侧或底部补齐一个像素，坐标仍以原始画面为准 |

桌面采集、输入、无障碍协议和光标均由 CyberHand 直接实现。Linux 版本将 D-Bus 客户端库编入可执行文件。`exec` 和 `agent` 需要可访问的模型服务。仅使用文本、文件和网络工具的 `agent` 任务无需图形桌面。

### 在 Wayland 上试用

在目标图形会话的终端中运行。先查看屏幕，再在屏幕内选一个可见的点试移鼠标。下面以 `eDP-1` 为例，用第一条命令返回的实际 ID 替换它。第二条只移动指针，第三条把当前画面保存为本地 JPEG。

```sh
cyberhand use --once list-displays
cyberhand use --once --display eDP-1 move 320 240
cyberhand use --once --display eDP-1 screenshot
```

- **GNOME 和 KDE** 通过系统的 [RemoteDesktop](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html) 和 [ScreenCast](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html) 门户请求授权。弹窗中选择指定的整块屏幕。枚举显示器无需授权。单独截图只请求共享屏幕，查询指针也可能需要共享。输入需要键盘、鼠标和屏幕授权，键盘事件交给当前焦点。
- **Sway、Cage 等 wlroots 会话** 按合成器实际公开的协议选择后端。读屏使用 `ext-image-copy-capture-v1` 和输出图像源，或 `wlr-screencopy-unstable-v1`。输入需要虚拟指针和虚拟键盘协议。合成器已允许直接访问时可能没有弹窗。缺少相关协议时尝试桌面门户，只有录屏门户的桌面无法由此获得键鼠权限。
- **鼠标与接管**　操作使用现有系统指针，用户仍能移动鼠标和打字。请勿同时操作同一窗口。可用终端 Ctrl+C、桌面上的“停止共享”或 Harness 的 `/stop` 中止。能读取指针位置时，操作期间检测到指针偏离预期轨迹会交还控制。部分合成器不提供指针位置，不能依靠移动鼠标停止。Wayland 下没有全局双击 Esc 监听。
- **连续使用**　[Harness](#cyberhand-harness) 在启动时统一申请桌面权限。独立的命令行进程不继承这份授权。`--once` 结束即释放授权，每次运行可能再次弹窗。需要多条命令时，可用[常驻服务和长连接](#单次操作与常驻服务)。同一条 `use connect` 连接可复用授权，首次从只读升级到输入时会再请求授权。断开连接或结束命令行 Agent 任务后即释放授权。

`use screenshot` 只取一帧。[Skydive](#画面传输) 在同一授权会话内持续取帧，直接编码 H.264 并通过 WebRTC 发送。GNOME 和 KDE 使用门户返回的 PipeWire 连接。当前支持 ClientNode 版本 6、激活区版本 1 和共享内存中的 32 位 RGB 图像。只提供 DMA-BUF 或无法唯一定位目标屏幕时会报错。

## CyberHand Harness

Harness 是独立的桌面程序，直接运行[内置 Agent](#内置-agent)。它使用同一套主模型、工具、权限和工作目录。桌面输入框、麦克风和图形依赖只随 Harness 构建。可以[单独安装](#手动安装)后运行 `chh`，也可以从源码运行。

```sh
cargo build --release --locked -p cyberhand-harness
cargo run --release --locked -p cyberhand-harness
```

要在登录后保持隐藏，用 `cyberhand-harness --background` 启动。后台待命不创建绘图设备。单击托盘图标或再次启动程序即可唤出。Windows 和 X11 也可以按 **Alt+X**。Windows 从后台进程启动时，系统可能保留原应用的键盘焦点。此时点击输入框或按唤醒键即可输入。

Linux 支持原生 Wayland 和 X11，需要可用的 Vulkan 或 OpenGL ES 驱动和所用语言的字体。X11 还需要 XKB 键盘库，精简的 Debian 或 Ubuntu 桌面可能需要补装 `libxkbcommon-x11-0`。Linux 通过 StatusNotifierItem 注册托盘，桌面面板可用 DBusMenu 绘制菜单。没有托盘也能用指令。

Wayland 下，Harness 在启动时申请一次屏幕、鼠标和键盘权限，包括用 `--background` 启动时。在系统对话框里选择要共享的显示器。合成器已允许原生采集和输入时无需弹窗。再次唤出、提交新任务、`/new`、`/reload` 和 `/stop` 都保留本次启动的授权。空闲时系统可能仍显示共享指示，Harness 不持续取帧，也不占用键鼠锁。

输入 `/status` 查看授权状态。取消授权或在桌面上选择“停止共享”后，仍可进行文字对话。需要桌面权限的操作会停止，本次运行不会再弹窗。用 `/quit` 完全退出后，共享结束。下次启动会重新申请。

Wayland 下窗口的位置和焦点由合成器决定。半透明底色不采样桌面。菜单和预览放在输入框下方，长列表可滚动。可在桌面设置里把启动 `cyberhand-harness` 绑定为快捷键。

### 第一个任务

1. 在[配置目录](#文件分工)设置模型和凭据。也可用 `/model` 从目录选择主模型。只打开输入框或浏览模型不会发起推理。**默认允许以当前用户权限读写文件和运行 Shell。** 可在 `config.json` 设置 `{"agent":{"file_access":"workspace","shell":false}}`，限制文件工具并关闭 Shell。
2. 输入“核对这两张表的库存，遇到口径不一致先问我，最后展示差异表和报告文件”，附加两份 CSV，按 Enter 或点击箭头。发送后浮窗默认收起。要连续输入，可在 `/settings` 开启“发送后保留浮窗”。收起时，Wayland 由合成器决定下一个焦点窗口。Windows 和 X11 会尝试恢复之前的焦点，如果已切到别处则保留用户的选择。
3. 执行中唤回，发送新内容可引导正在执行的任务。没有内容时点击方块、用 `/stop` 或按[当前桌面的停止方式](#停止操作)停止。正在收尾时可以编辑草稿。显示“已停止”后，点三角形、用 `/continue` 或 `/retry` 继续。空白输入框按 Enter 不会停止任务。用 `/force-stop` 可立即中断任务和收尾推理，Windows 和 X11 也可按 **Ctrl+Alt+X**。
4. 主模型用 `show` 展示结果或提问，配置语音合成后也可以用 `speak`。它自行选择交付方式。中间推理、工具回执和 `handoff` 内容不会自动弹出或播报。

### 会话和指令

首次接受任务时，Harness 把主会话的完整 ID 写入 `app.json` 或 `app.jsonc` 的 `pinned_session`。以后无论从哪个目录唤醒或重启，都会继续这个会话。输入框草稿和撤销记录只在当前进程内保存。收起不会停止任务，退出会清空草稿。重启后能恢复会话历史，后台进程不会重新启动。

在文字输入框直接键入 `/`，候选列表显示在输入框上方。从语音切回文字后，即使保留了暂停的录音，也在输入框里编辑指令。有草稿时用 **Ctrl+/** 可打开独立指令行。语音模式按 **/** 也会打开独立指令行，录音继续。独立指令行固定在候选列表下方，筛选时输入位置不动。用上下键选择、Tab 补全、Enter 确认。长列表可连续滚动。以 `//` 开头或含附件的正文按普通输入处理。按 Esc 关闭菜单、取消当前录音或收起输入框。

| 指令 | 操作 |
| --- | --- |
| `/model`、`/effort` | 选择主模型和思考强度，Enter 保存，S 仅本次。也可输入 `/model 提供商/模型`、`/effort high` 或 `/effort default` |
| `/new` | 新建并固定主会话 |
| `/resume`、`/pin` | 从最近 64 个主会话中选择，也可直接在指令后加完整 UUID。切换会话后自动固定 |
| `/tasks`、`/stop` | 查看任务，选中后按 Enter 或用 `/stop ID` 取消单项。省略 ID 停止整组任务 |
| `/force-stop`、`/continue`、`/retry` | 强制中断，或继续已停止的任务。`/retry` 与 `/continue` 等效 |
| `/voice`、`/text`、`/voice-once` | 切换语音或文字输入，或只说一段 |
| `/pause`、`/resume-recording`、`/retake` | 暂停、继续或重录 |
| `/attach`、`/history`、`/send`、`/focus` | 选择文件、复用历史文字、发送当前输入或聚焦输入框 |
| `/messages`、`/timeline` | 打开最新一条展示或播报，或直接打开时间线。可跨会话查看和引用 |
| `/annotations` | 管理[屏幕批注](#屏幕批注)，按会话撤回、重做、切换图层、暂存或恢复 |
| `/shows`、`/hide-shows`、`/hide-all` | 恢复未关闭的卡片、只收起卡片或收起所有窗口 |
| `/dismiss`、`/dismiss-all` | 关闭当前卡片，或关闭全部通知并保留待答问题 |
| `/context`、`/usage`、`/compact` | 查看上下文或用量，按需[压缩会话](#固定会话的闲时压缩) |
| `/live 任务内容` | 在本次任务中向[千问实时模型](#千问实时语音和桌面视频)实时共享主屏。等待回答时暂停 |
| `/duplex`、`/duplex --live-screen` | 开始[全双工语音通话](#全双工语音通话)，持续上传麦克风。加 `--live-screen` 才同时共享主屏。浮窗内按 Esc 结束 |
| `/settings`、`/shortcuts`、`/mic` | 打开设置。`/shortcuts` 直达“快捷键”子菜单，`/mic` 直达麦克风列表 |
| `/user-voice` | 打开[认主](#认主)录制卡片，管理提供给主模型的声音样本 |
| `/show` | 本地试用展示浮窗、选项、自由输入和图上的指针效果。样例回答不会提交给模型 |
| `/status`、`/reload` | 查看任务、模型、固定会话和语音唤醒状态，或重读设置并清除临时选择 |
| `/help`、`/hide`、`/quit` | 查看指令、收起输入框、退出程序。有草稿或任务时退出需确认 |

任务结束或停止收尾完成后可以切换模型、会话或重读配置。手动编辑 `pinned_session` 后用 `/reload` 切换。文件中的 ID 已改变时，程序会提示重读。CLI 的 `--continue` 仍按调用方会话或目录查找，独立于 Harness 的固定项。

Harness 在 `app.json` 单独保存主模型和各模型的思考强度，例如 `{"model":"example/main","efforts":{"example/main":"high"}}`。未设置 `model` 时沿用 `config.json` 的 `agent.model`。`efforts` 中没有该模型时，只有与 CLI 主模型相同的配置会继承 `agent.effort`。`/effort default` 在 `efforts` 中为该模型写入 `null`，改用[模型的默认思考强度](#选择执行模型)。

### 从命令行控制常驻程序

在同一用户、桌面会话和配置目录下运行 `cyberhand-harness` 或短命令 `chh`。带下列子命令时，通过本机 IPC 联系已有实例，返回 JSON。`status` 和 `reload` 都不会展开浮窗或抢走焦点。

```sh
chh status
chh reload
chh model
chh effort high --temporary
chh shortcut wake alt+x alt+x --interval-ms 400 --temporary
chh mic
chh context
chh tasks
```

| 子命令 | 用途 |
| --- | --- |
| `status`、`reload` | 检查实际生效的模型、思考强度、快捷键冲突、录音与唤醒状态，或重读配置 |
| `focus`、`hide` | 聚焦当前问题、成果或输入框，或保留草稿收起输入框 |
| `shows [页码]` | 恢复未关闭的卡片。省略页码回到上次查看的位置，`shows 1` 打开最早一张。用 `status` 查看 `show_count`、`show_index` 和 `show_hidden` |
| `hide-shows`、`hide-all` | 只收起卡片，或收起全部窗口。重复调用仍保持收起 |
| `dismiss`、`dismiss-all` | 关闭当前通知或全部通知。当前卡片为待答问题时 `dismiss` 返回 `reply_required`，`dismiss-all` 保留问题。跳过须用 `answer ID --cancel` |
| `messages`、`messages --before 消息ID` | 按时间倒序读取最多 64 条摘要。`more` 为真时，用最后一条的完整 `id` 继续往前读 |
| `messages 消息ID` | 读取原文与卡片信息，不返回媒体数据。默认只读固定会话，跨会话操作每次都要加 `--all-sessions` |
| `messages --timeline`、`messages [消息ID] --open`、`messages 消息ID --play` | 打开时间线、查看指定消息或最新一条、回放播报原声。用 `status` 查看 `timeline`、`message_id` 和 `replaying` |
| `messages 消息ID --attach` | 将这条消息作为一个附件插入草稿并显示输入框。返回的 `attachments` 是草稿附件数。不会自动发送 |
| `quit` | 退出空闲实例。有草稿、录音、未完成任务或压缩时拒绝退出 |
| `send [文字] [--attach 文件]` | 发送独立的文字、附件或两者，保留浮窗草稿。多个文件重复写 `--attach`。用 `-` 从标准输入读取文字 |
| `attach [--focus] 文件…`、`send --draft` | 在光标处添加文件。加 `--focus` 同时打开草稿，不开麦、不发送。`send --draft` 明确提交文字草稿和附件，原声录音从录音界面或快捷键提交 |
| `send --steer 请求ID 文字` | 仅向 `status` 返回的 `request_id` 追加引导，可带附件。省略 `--steer` 时，运行中的请求拒绝重复开始 |
| `send --live-screen "任务内容"` | 仅对新任务持续分享主屏。不能与 `--steer` 同用。`status` 中的 `live_screen` 表示任务级共享状态 |
| `result 请求ID` | 按 `send` 返回的 `request_id` 取最终结果。运行时 `active: true`，结束后检查 `result.status`、`message`、`files` 和 `sources`。下一条请求被接收、切换会话或退出后旧 ID 失效 |
| `question`、`answer 问题ID 文字` | 获取待答问题并回答。可用 `--choice 2` 选第二项、`--cancel` 取消或用 `-` 读入标准输入 |
| `model [提供商/模型]`、`effort [级别]` | 省略参数列出选项。指定值默认保存，加 `--temporary` 仅本次生效 |
| `mic [设备ID]` | 省略参数返回设备列表、选中的 ID 和系统默认 ID。`mic default` 跟随系统，指定设备不在线时保留原设置 |
| `user-voice record` | 打开认主卡片。按空格或点击“开始录音”才会打开麦克风 |
| `user-voice [status]`、`user-voice set 文件.wav`、`user-voice on`、`user-voice off`、`user-voice clear` | 查看声样状态、导入并启用、启用、停用或清除。用 `set -` 从标准输入读取 Base64。这些命令也可以在 Harness 未运行时使用 |
| `shortcut [设置名] [组合键…]` | 列出或设置快捷键。设置名与 `app.json` 一致，如 `force_stop`。多个组合键表示按顺序触发，`--interval-ms` 默认 400。用 `off` 禁用，`default` 恢复默认 |
| `glass-cursor on`、`glass-cursor off` | 开关坐标操作的流光主光标 |
| `glass-annotations on`、`glass-annotations off` | 独立开关流光批注。加 `--temporary` 仅本次生效 |
| `annotate [--session UUID] [--display ID] 操作` | 操作 [Harness 的批注](#屏幕批注)。省略会话时跟随固定会话，无固定会话时使用本次运行的临时画面 |
| `smooth-pointer on`、`smooth-pointer off` | 设置下次任务是否平滑移动系统鼠标。加 `--temporary` 只在本次运行生效 |
| `keep-open-after-send on`、`keep-open-after-send off` | 发送文字或原声后保留浮窗或自动收起 |
| `auto-record-next-turn on`、`auto-record-next-turn off` | 开关原声回复后的自动录音。`status` 的 `next_recording_pending` 表示正在等待本轮结束 |
| `voice-wake on`、`voice-wake off` | 开关已配置的语音唤醒。开启后收起浮窗也会监听麦克风，只有明确需要时才开启 |
| `sessions`、`new`、`resume UUID`、`pin UUID` | 列出最近会话 ID，新建并固定会话，或切换固定会话 |
| `tasks`、`stop [ID]`、`force-stop` | 列出任务，停止单项或整组，或强制中断 |
| `continue`、`retry` | 在原会话继续已停止的任务，保留未发送的草稿 |
| `context`、`usage`、`compact [重点]` | 查询上下文与用量，或请求压缩 |

模型、思考强度、麦克风、快捷键、流光、连续对话和语音唤醒设置都默认保存，保留原有注释。加 `--temporary` 可仅应用到重载或退出。即使写入失败，关闭语音唤醒或取消下一次录音也会立即生效。普通 `status` 不含设备 ID、草稿、密钥或服务地址。

检查退出码和 JSON 的 `status`。`not_running` 表示没有正在运行的实例，`busy` 表示当前有任务、输入或压缩操作占用资源，`invalid_config` 表示配置未成功重载。遇到 `shortcut_conflict` 或没有收到回执时，先用 `status` 核对生效状态。停止和压缩异步执行，收到请求后可再查询进度。

命令行中的文字按原文发送，`/quit`、`@路径` 都不会作为本地指令解析。相对路径以调用命令的目录为准。`send` 成功表示输入已通过校验并被接收，任务仍在后台运行。收到超时后先查状态，避免重复发送。问题 ID 仅在当前提问有效，已经开始编辑或录音时保留本地回答。只有 `question` 返回提问内容，`status` 只显示是否在等待。仅向可信的本机进程开放同一桌面和用户权限。

内置 Agent 的 `shell` 工具可用环境变量 `CYBERHAND_HARNESS_EXE` 定位当前程序。Bash 可运行 `"$CYBERHAND_HARNESS_EXE" status`，PowerShell 可运行 `& $env:CYBERHAND_HARNESS_EXE status`。正在执行任务时不能重载自己的配置。

### 附件与回答

- 在 Windows 和 X11 用 `/move` 进入键盘移动模式，方向键移动浮窗，按住 Shift 微调，Tab 切换屏幕，Home 回到底部默认位置，Enter 确认，Esc 还原。下次唤出仍跟随指针所在屏幕。
- 在 Windows 和 X11 的其他应用选中文字后唤出输入框，用 `/quote` 将选择作为可编辑的引文插入光标处。`/selected` 则读取之前文件视图中的文件选择。两者均不会模拟复制、改写剪贴板或发送草稿。Windows 文字控件需提供 UI Automation 文本选区。X11 优先读取目标窗口的 PRIMARY 文字。GTK 等应用用隐藏窗口持有选区时，Harness 会通过 AT-SPI 获取当前焦点控件的一段选文。无障碍接口不读取密码框。可在 `/shortcuts` 设置直接引用快捷键，`quote` 沿用 `wake` 的键序列格式，默认不绑定。
- 在 Windows 和 X11 用 `/snip` 暂时隐藏输入框，冻结指针所在屏幕。拖选区域，或用方向键定位并按两次 Enter 标出对角。Shift 每次移动 10 像素，Ctrl 移动 100 像素，Home 和 End 跳到左上角和右下角，Tab 切换显示器。Esc 或右键取消。选区作为 PNG 插入草稿，发送前只在内存中保留。可在 `/shortcuts` 绑定 `snip`，默认不绑定。
- 没有菜单时，Tab 和 Shift+Tab 依次选中并预览附件，Alt+左右键调整顺序。文字和回答中的纯文本选区可用 Ctrl+C 复制、Ctrl+X 剪切。显示结果时用 PageUp 和 PageDown 滚动，Ctrl+Shift+C 复制文件路径，连续按可轮换文件。
- 输入 **@** 选择文件，或在空白输入框用上下键复用当前会话的文字。用 **Ctrl+V** 粘贴文字、图片或文件。Wayland 支持 UTF-8 文本、PNG 和本地文件 URI 列表。Windows 和 X11 还可拖入文件，或按 **Alt+Shift+X** 附加前台文件管理器中的选区。Windows 支持资源管理器和桌面。X11 要求前台窗口通过 PRIMARY 提供本地文件 URI。选区快捷键不会模拟复制或改写剪贴板。
- 每个附件在正文光标处占一个字，可替换选区。点击下沿小图选中附件，拖到另一张卡片上调整顺序，点 × 移除。可用方向键、Shift 选区、退格、Delete 和 Ctrl+Z 编辑。正文中的长文件名会省略，悬停可查看名称、类型、大小和图片预览。相同路径只附加一次。
- 支持只发附件。文字和原始附件按正文顺序传递，单次最多 64 段，合计 32 MiB。不同目录的同名文件可以同时添加。Windows 下，标记为离线或按需下载的图片只显示图标。主动发送时程序才会读取这类文件，系统可能下载其内容。发送前检查文件、大小及模型能力。文件移走、无权读取或超限时，整条消息不发送，草稿保留。详见[附件与语音指令](#附件与语音指令)。
- 正式的 `show` 浮窗可显示文字、图片、表格和 `agent.file_access` 范围内的本地文件。长内容可滚动，点击文件旁的“复制路径”可取得绝对路径。`wait_for_reply: true` 表示等待回答。选择一行或在最后一行输入自己的答案，然后点击“提交”或按 Enter。也可用麦克风回答。关闭问题会通知模型已取消。回答只属于该次提问，输入 `/quit` 也按普通文字处理。
- 同一组相邻的 `show` 和 `speak` 共享一次回答。无需回复时，如果卡片已显示但播报失败，只有 `speak` 返回失败，模型可以避免重复展示。纯语音提问可以用唤醒键打开文字回答。停止任务会取消等待、录音、播报和在途转写，迟到的结果不会交给后续任务。

#### 切换未关闭的卡片

连续收到多张 `show` 时，点击卡片上方的圆角方块可切页，放大的一格表示当前页。点击正文或输入 `/shows` 聚焦后，用 **←** 看上一张、**→** 看下一张。回答框已有文字时，左右键移动光标，**Alt+←** 和 **Alt+→** 仍可切页。查看旧卡片时，新通知会增加页码，保留当前阅读位置。

点卡片右上角的减号只收起卡片。收起期间的新通知也留在卡片里。用 **Alt+H**、`/shows` 或托盘中的“未关闭的卡片”恢复。点 **×** 关闭当前卡片。多张卡片堆叠时，点上方页码条右侧的“全部关闭”可关闭所有通知，保留待答问题和已输入的回答。

这组卡片只在当前进程和固定会话中保留。最多同时保留 256 张通知，满时会告知模型需要先关闭部分通知。待答问题单独保留。关闭卡片、切换会话或退出后，仍可从消息历史查看已保存的内容。

#### 查看模型消息

在空输入框按 **←** 或输入 `/messages` 打开最新一条消息。已有草稿时按 **Ctrl+/** 再输入 `messages`。点击卡片上方的左右箭头，或按 **←** 看更早一条，按 **→** 看更新一条。历史问题只读。播报显示原文和时长，有录音时点击上方的播放键或按空格回放、停止。按 **Alt+D** 关闭详情。

点击两个箭头之间的时间轴图标或按 **Esc** 打开时间线，也可直接用 `/timeline`。用上下键选择，Enter 查看。按 **Tab** 或点击右上角切换“当前会话”和“全部会话”。全部会话按时间混排，每条标明来源会话的短 ID。切换范围不会更改固定会话。输入过的文字仍从 `/history` 复用。

点击卡片上方的**引用**，或在详情或时间线有焦点时按 **Alt+Shift+X**，当前消息就会作为一个附件插入草稿。它和选中文件共用 `attach` 快捷键，改绑后两处同时生效。可以和文件一起排序、删除或撤销。原声录音时输入 `/` 也能调出时间线并加入引用。只有发送草稿时，模型才会收到引用内容。

- 引用展示时包含标题、正文、表格、选项和当时的图片预览。文件只引用文件名，原文件需要单独附加。图文引用在编辑器里占一个位置，发送时计为文字和图片两段，模型须支持图片输入。
- 引用播报时只附上原文。录音留在原会话中供本地回放。

新产生的 `show` 和 `speak` 分别以 `presentation` 事件保存在固定会话的 JSONL 中。卡片保存当时的图片预览，文件只保留路径。播报保存原文和实际送到播放设备的单声道 PCM16，打断后可回放已送出的部分。图片与音频内联为 Base64，压缩会话后仍保留。请按包含私人内容的文件保管日志。

回放不调用模型或语音合成服务，也不追加新记录。自动恢复上下文时跳过这些展示记录。旧会话中未保存的卡片和声音无法补录。

#### 从 Linux 文件管理器附加文件

部分文件管理器没有通过 X11 PRIMARY 共享文件选择。可以手动复制后在输入框粘贴，也可以用文件管理器的自定义操作直接交给常驻的 Harness。下面两个菜单都能用 Shift+F10 和方向键操作。文件管理器把 `%F` 展开成独立的本地路径参数，不经过 Shell。选择文件后会打开草稿，确认内容后按 Enter 发送。

<details>
<summary>添加 Thunar 或 PCManFM 菜单项</summary>

请先启动 Harness，并确保文件管理器能找到 `cyberhand-harness`，需要时把 `Exec` 中的程序名换成绝对路径。若已设置 `XDG_DATA_HOME`，用它替代下方的 `~/.local/share`。

Thunar 使用“发送到”菜单。将以下内容保存为 `~/.local/share/Thunar/sendto/cyberhand.desktop`。

```ini
[Desktop Entry]
Type=Application
Name=CyberHand
Exec=cyberhand-harness attach --focus -- %F
Icon=mail-attachment
Terminal=false
```

PCManFM 使用 libfm 的文件操作菜单。将以下内容保存为 `~/.local/share/file-manager/actions/cyberhand.desktop`。如果没有出现菜单，请确认文件管理器已启用操作模块，在 Debian 上对应 `libfm-modules`。

```ini
[Desktop Entry]
Type=Action
Name=CyberHand
Icon=mail-attachment
Profiles=files;

[X-Action-Profile files]
Exec=cyberhand-harness attach --focus -- %F
MimeTypes=all/allfiles;
```

</details>

### 唤醒和外观

在 `/settings` 或托盘的“设置”中选择**快捷键**，也可用 `/shortcuts` 直接打开。按 ↑ 或 ↓ 选择操作，按 Enter 或 → 进入编辑，按下新的组合键后选择单次或连续两次触发。按 Esc、← 或点击左上角的“返回”可逐级返回，保留原来的选中项。

点击选项或按 Enter 保存到原来的 `app.json` 或 `app.jsonc`，保留其他字段和注释。按 S 只在本次运行生效，重启或 `/reload` 恢复文件设置。

| 默认快捷键 | `app.json` 字段 | 操作 |
| --- | --- | --- |
| Alt+X | `wake` | 唤出输入框，在原声待说话状态开始录音。输入框可见时再次按下可提交已有输入，即使焦点已移走 |
| Alt+Z | `focus` | 只恢复并聚焦输入框，保留收起的卡片，不开始录音或发送草稿 |
| Alt+D | `dismiss` | 关闭当前卡片。遇到待答问题先提示，3 秒内再按一次才跳过。编辑或收起问题会取消确认 |
| Alt+Shift+D | `dismiss_all` | 关闭所有通知，保留待答问题和回答草稿 |
| Alt+H | `hide_all` | 暂时收起全部窗口，暂停手动录音，保留草稿。有收起的卡片时再按一次恢复卡片。全双工通话中收起会结束通话 |
| Ctrl+Alt+X | `force_stop` | 强制中断当前任务和收尾推理，停止播报和转写，本次暂时关闭语音唤醒 |
| Alt+Shift+X | `attach` | 在历史详情或时间线引用消息，在文件管理器附加所选文件 |
| Alt+S | `toggle_input` | 切换语音和文字输入 |
| Alt+V | `voice_once` | 单次语音输入，发送后返回文字 |
| Alt+Space | `pause_recording` | 暂停录音 |
| Alt+C | `resume_recording` | 继续录音 |
| Alt+R | `retake_recording` | 录制中或暂停时重新录制 |

各快捷键均可独立配置。下面的示例保留默认唤醒键和外观，关闭了添加选中文件的快捷键。

```json
{
  "wake": { "keys": ["alt+x"], "interval_ms": 400 },
  "attach": null,
  "glass_cursor": true,
  "glass_annotations": true,
  "microphone": null
}
```

全局快捷键和流光光标适用于 Windows 和 X11。Wayland 下保留已保存的设置，不注册全局按键。

任意快捷键可设为 `null` 关闭。`keys` 中每个元素是一个全局组合键，支持 1 至 32 步。字母、数字和 Space 须搭配 Ctrl、Alt、Super（Win）中的至少一个，也可加入 Shift。F1 至 F24 可以单独使用。不同操作不能共用组合键。录音控制键只在对应状态注册。系统拒绝注册时可用 `chh status` 检查 `shortcut_conflicts`。

例如 `"keys": ["alt+x", "alt+x"]` 需要松开 X 再按一次，两次按下的间隔不能超过 `interval_ms`，长按不算连按。修改全局唤醒键不会改变 `config.json` 中的停止手势。

Windows 和 X11 的输入框默认位于指针所在屏幕的工作区底部居中，距底边 72 个逻辑像素。拖动左侧指针可移动浮窗。文字框为 560 × 64，原声模式收窄到 352 × 64。点击玻璃轮廓外的透明留白和圆角外侧时，下方应用会收到点击。伸出输入框的附件仍可点选和拖动。

玻璃中心轻微放大下方画面，圆边折射更明显。打开前只取样所在区域。Windows 显示期间异步更新背景并排除输入框自身，X11 使用打开前的局部画面。X11 通过 SHAPE 设置鼠标可操作区域，没有合成器时用局部画面合成玻璃。移动后原位置的取样会失效。收起后停止绘制和取样。背景只在本机内存中处理。

系统不允许读取桌面背景时，输入框、提问和菜单仍可使用，玻璃折射效果会减弱。请求实际截图时，采集失败会返回错误。

Windows 和 X11 上，Harness 发起的坐标操作默认使用流光主光标。可在设置中关闭，或设置 `"glass_cursor": false`。关闭流光或桌面无法透明合成时沿用普通坐标光标。无障碍多光标和独立 CLI 沿用[原有样式](#agent-光标)。

Harness 默认开启流光批注。可用 `/settings` 的“流光批注”或 `"glass_annotations": false` 单独关闭。高光短暂扫过笔迹后静止，贴图区域保留原色。普通 CLI 使用纯色笔迹。

Harness 默认平滑移动系统鼠标。在 `/settings` 关闭“平滑移动鼠标”、运行 `chh smooth-pointer off` 或在 `app.json` 设置 `"smooth_pointer": false`，下次任务就会直接定位。它和流光外观独立。

### 语音输入和转写

用 `/mic` 选择设备，也可以右击语音按钮或声波。设备较多时可以用滚轮或触控板连续滚动，拖动右侧滚动条，或按住方向键逐行选择。勾选标记表示当前设备。默认每次开始或继续录音时跟随系统输入设备。指定设备后，`microphone` 保存系统设备 ID。设备离线会提示，不会擅自切到其他麦克风。Windows 使用 WASAPI，Linux 录音与播放需要 PulseAudio 或 PipeWire-Pulse 服务和 `libpulse.so.0`。

| 主模型与协议 | 点击波形按钮后的行为 |
| --- | --- |
| 支持音频输入 | 优先使用原声。中央声波反映实际音量，计时按采样计算。默认发送时交给主模型。千问可另行开启[实时麦克风](#千问实时语音和桌面视频) |
| 不支持音频，已配置转写 | 草稿保持可见、可编辑，右侧显示声波。点勾号或按 Enter 结束录音并转写 |
| 不支持音频，未配置转写 | 隐藏语音入口 |

原声模式下可拖入附件。点中央声波暂停，“继续”接着录，“重录”从零开始。录制中和暂停后均可发送。默认发送或取消后留在待说话状态，点击中央提示或按唤醒键开始下一段。每段手动录音上限为 10 分钟。收起或切回文字会暂停并保留手动录音。提交前，本地录音只保存在内存中，取消、重录、切换到其他主模型或会话时会清除。启用实时输入时，已经上传的声音无法撤回。原声发送只带上附件，保留未发送的文字草稿。转写结果插入光标处，需要另行发送。

连续对话时，可以在 `/settings` 分别开启两个选项。默认都关闭。按 Enter 保存，按 S 仅本次生效。也可在 `app.json` 中加入以下字段。

- **发送后保留浮窗**（`"keep_open_after_send": true`）适用于文字和原声。发送后可直接追加引导，也可以点方块停止任务。
- **回复后自动开始录音**（`"auto_record_next_turn": true`）只对原声对话生效。Agent 正常完成且播报结束后，浮窗会显示并开始下一段录音，仍由你发送。等待期间手动收起、停止任务、切回文字或关闭此选项都会取消这次续录。单次语音和听写不触发续录。

**提交的原声会写入本机会话的 JSONL 日志，压缩后仍保留。** 语音指令、运行中追加的语音引导和语音回答都能在停止任务、重启或切回文字后继续使用。恢复时会把尚未压缩的原声发给当前选择的主模型。换模型前请确认新服务可以接收这些录音。使用 `/new` 开始独立会话，详见[原声历史](#原声历史)。

#### 认主

认主默认关闭。它给支持音频输入的主模型提供一段你的原声，方便模型区分说话人。识别效果取决于模型，不能用作身份验证或操作授权。

1. 在 `/settings` 中选择“认主”，也可以输入 `/user-voice` 或运行 `chh user-voice record`。录制使用 `/mic` 选中的麦克风，打开卡片期间暂停语音唤醒。
2. 按空格开始、暂停或继续。说什么都可以，建议 **5–30 秒**。卡片会按界面语言随机给出中文或英文例句，按 `N` 换一句。按 `R` 重录。
3. 按 `S` 或点击“保存并启用”。在录制中也可以直接保存。按 Esc 放弃未保存的录音，原声样保持不变。方向键或 Tab 切换按钮，Enter 执行。

已开启时，下一轮请求会附带 `This is the user's voice.` 和声样。已有会话从开启处追加，新会话和压缩后的上下文放在开头。每次构造上下文只放一份，文字提问也会带上。切换到只支持文字或仅靠转写输入的模型时自动跳过。模型请求可能重复传输同一段声样，服务商的音频和上下文限制仍然适用。

声样以 Base64 保存在 `~/.cyberhand/user-voice.json`，设置了 `CYBERHAND_HOME` 时使用该目录。**Base64 未加密**。会话日志只记录定位所需的随机标识，不复制这段音频。`chh user-voice off` 保留本地声样，`chh user-voice on` 再次启用，`chh user-voice clear` 移除本地声样。更改从下一次任务或通话生效，已经发给模型的内容无法撤回。

其他程序可以用 `chh user-voice set my-voice.wav` 导入自己录好的 16 kHz、单声道、16 位 PCM WAV，或把同一文件的纯 Base64 通过标准输入传给 `chh user-voice set -`。`chh user-voice status` 只返回是否存在、是否启用和时长等信息。

#### 选择转写和播报模型

Harness 的转写和播报默认关闭，分别用 `app.json` 的 `transcription.model` 和 `speech.model` 选择。**同一个 Omni 模型可以既做主模型，又负责朗读。** 主模型能直接听懂录音时，Harness 跳过转写。普通任务只有 `speak` 会请求音频。[全双工通话](#全双工语音通话)直接播放模型的语音回复。

例如，在 `models.json` 中为同一个网关配置一个 Omni 模型和两个专用语音模型。替换实际地址、模型 ID 和密钥变量名。每个模型可覆盖服务商的默认 `api`。

```json
{
  "providers": {
    "gateway": {
      "base_url": "https://models.example.com/v1",
      "api_key_env": "GATEWAY_KEY",
      "api": "openai-completions",
      "models": [
        {"id":"omni","type":"omni","tools":true,"input":["text","audio"],"output":["text","audio"]},
        {"id":"listen","type":"asr","api":"openai-asr","input":["audio"],"output":["text"]},
        {"id":"narrate","type":"tts","api":"openai-tts","input":["text"],"output":["audio"]}
      ]
    }
  }
}
```

在 `app.json` 中选择同一个模型对话和朗读。示例音色需换成该部署提供的名称或 ID。切换到不支持音频输入的主模型后，`gateway/listen` 才会收到听写录音。

```json
{
  "model": "gateway/omni",
  "speech": {"model": "gateway/omni", "voice": "coral"},
  "transcription": {"model": "gateway/listen"}
}
```

也可以将 `speech.model` 改成 `gateway/narrate` 使用专用合成服务，或将 `transcription.model` 改成 `gateway/omni` 让它为其他主模型转写。转写需要音频输入和文字输出，播报需要文字输入和音频输出。两项能力独立检查。只做听写或播报的模型无需支持工具。

| 模型 `type` | 兼容协议 `api` | 追加到 `base_url` 的路径 | 用途与请求字段 |
| --- | --- | --- | --- |
| `chat` 或 `omni` | `openai-completions` | `/chat/completions` | 听写用 `input_audio`，播报用 `modalities` 和 `audio` |
| `chat` 或 `omni` | `openai-responses` | `/responses` | 支持 `input_audio.audio_url` 的部署可听写，暂不支持播报 |
| `chat` 或 `omni` | `qwen-realtime` | 完整 WebSocket 地址 | `audio` 接收完整录音，`live_audio` 输入和输出分别启用实时麦克风和流式播报 |
| `asr` | `openai-asr` | `/audio/transcriptions` | 上传 `file` 和 `model` |
| `asr` | `deepseek-asr` | 官方根地址追加 `/v1/tools/asr`，兼容网关追加 `/tools/asr` | 只上传 `file` |
| `asr` | `elevenlabs-asr` | `/v1/speech-to-text` | 上传 `file`、`model_id`，关闭时间戳 |
| `tts` | `openai-tts` | `/audio/speech` | 发送 `input`、`model`、`voice`，请求 PCM |
| `tts` | `deepseek-tts` | 官方根地址追加 `/v1/tools/tts`，兼容网关追加 `/tools/tts` | 发送 `text`、`voice_id`，请求 PCM |
| `tts` | `elevenlabs-tts` | `/v1/text-to-speech/{voice}/stream` | 音色用 ID，发送 `text`、`model_id`，请求 `pcm_24000` |

**ElevenLabs 的 `base_url` 填服务根地址**，例如 `https://api.elevenlabs.io`。转写和播报都会保留网关路径前缀，已有的 `/v1` 不会重复追加。OpenAI 兼容服务的版本前缀由网关地址提供。

**DeepSeek 官方的转写、播报、搜索和抓取都可以填 `https://api.deepseek.com`。** 地址末尾已有 `/v1` 或 `/v1/tools` 也可以。使用预置语音模型时无需填写地址。自行覆盖预置地址时请显式指定 `api_key_env`。

服务商名称和模型 ID 不决定协议。ElevenLabs 兼容协议使用 `xi-api-key`，表中其他协议使用 Bearer。远端 HTTP 接口须使用 HTTPS，实时连接使用 WSS。本机回环服务可用 HTTP 或 WS。修改后执行 `chh reload`。

也可直接使用预置的 [DeepSeek 语音识别](https://api-docs.deepseek.com/zh-cn/guides/asr/) 和[语音合成](https://api-docs.deepseek.com/zh-cn/guides/tts/)。在 `app.json` 中按需保留以下两项，设置 `DEEPSEEK_API_KEY` 或本机 `auth.json` 的 `deepseek` 凭据即可。

```json
{
  "transcription": {"model":"deepseek/asr"},
  "speech": {"model":"deepseek/tts","voice":"stella"}
}
```

#### 千问实时语音和桌面视频

下面的 `models.json` 示例使用阿里云百炼北京地域的 `qwen3.8-omni-flash-realtime`。把 `{WorkspaceId}` 换成该业务空间的 ID，并将同一空间的密钥放在 `QWEN_REALTIME_API_KEY` 环境变量中。模型和地域对应的域名见[百炼 WebSocket 接入说明](https://help.aliyun.com/zh/model-studio/omni-realtime-websocket-access)。

`qwen-realtime` 的 `base_url` 填写完整的 WSS 路径，省略 `?model=...`。CyberHand 只追加模型参数，保留部署或网关指定的域名和路径。

**示例开启了实时麦克风。手动录音时，点击发送前声音就会上传。** 希望录完再发时，从 `input` 移除 `live_audio`，保留 `audio`。只需播报时可单独保留 `output` 中的 `live_audio`。

```json
{
  "providers": {
    "qwen": {
      "api": "qwen-realtime",
      "base_url": "wss://{WorkspaceId}.cn-beijing.maas.aliyuncs.com/api-ws/v1/realtime",
      "api_key_env": "QWEN_REALTIME_API_KEY",
      "models": [{
        "id": "qwen3.8-omni-flash-realtime",
        "type": "omni",
        "tools": true,
        "input": ["text", "image", "audio", "live_audio", "live_video"],
        "output": ["text", "live_audio"]
      }]
    }
  }
}
```

在 `app.json` 中设置主模型和播报音色。主模型能听懂原声时跳过听写。也可以只配置其中一项。

```json
{
  "model": "qwen/qwen3.8-omni-flash-realtime",
  "speech": {"model": "qwen/qwen3.8-omni-flash-realtime", "voice": "Tina"},
  "transcription": {"model": "qwen/qwen3.8-omni-flash-realtime"}
}
```

重新加载配置后，可用普通文字请求测试播报。千问实时接口的四项能力独立配置。

| 配置位置 | 值 | 用途 |
| --- | --- | --- |
| `input` | `audio` | 接收完整录音、音频附件和听写。使用标准 44 字节头的 16 kHz 单声道 PCM16 WAV。没有实时输入时，原声在提交后上传 |
| `input` | `live_audio` | 全双工通话和手动录音时边录边传。音频文件仍须声明 `audio` |
| `output` | `live_audio` | 通话回复和 `speak` 播报均使用 24 kHz 单声道 PCM16，边接收边播放 |
| `input` | `live_video` | 允许按下表实时共享桌面。只需语音时可省略 |

图片附件使用不超过 180 KiB 的 JPEG 或 PNG。千问实时接口无法上传 MP4 等视频文件，`video` 也不会启用桌面共享。边录边转写使用[自定义 WebSocket 接口](#整段和流式转写)。

##### 全双工语音通话

主模型和 `speech.model` 选用同一个千问实时配置，输入、输出都声明 `live_audio`，填写部署支持的 `speech.voice`。在空闲的文字浮窗中输入完整命令并按 Enter。无需配置听写或语音唤醒。

| 命令 | 本次通话共享的内容 |
| --- | --- |
| `/duplex` | 只持续传输麦克风音频。即使模型支持视频，也不会自动传屏 |
| `/duplex --live-screen` | 同时上传麦克风和整个主屏。需要 `live_video` 输入。以麦克风采样为时间基准，约每秒一帧，单帧最多 1080p、180 KiB |

等浮窗显示“请说话”后开口。同一条连接同时收发音频，千问检测到约 500 毫秒的静音后提交这一句，Harness 再请求回答。播放和运行前台工具时都可以直接插话。通话期间暂停语音唤醒，无法追加文件或独立截图。建议使用耳机，外放声音可能触发误打断。

通话中只提供前台工具。模型请求后台任务或独立截图时，整批调用会在执行前被拒绝，通话继续。若 `read` 或 MCP 返回媒体，只有对应的调用会收到 `tool_media_unavailable`，同批其他工具仍可执行。

在浮窗内按 **Esc**、点击停止、隐藏浮窗，或执行 `cyberhand-harness stop` 即可挂断。`cyberhand-harness status` 的 `duplex` 显示 `connecting`、`listening`、`speaking`（检测到你说话）、`thinking`、`playing` 或 `buffering`（暂存并恢复通话），通话外为 `null`。通话时 `live_audio` 和 `live_screen` 表示正在采集并共享的范围。暂存期间对应标志仍为真，此时网络可能中断，恢复后会补传。

**插话会停止旧回答的播放并取消当前前台工具。** 已经发生的操作可能留下部分结果，重复操作前请先核实。Harness 按播放设备报告的进度截取回答，请求千问从当前上下文移除整条旧回答，再分段回填已播原声。确认删除和每段回填后才请求下一次回答。缺少确认或工具调用不完整时，从本机记录重建连接。设备进度只估算播放位置，模型可能听错截断的音节，删除回执也无法证明服务端已清除所有副本。

**长通话会压缩历史。** 在请求回答前、工具执行后和回答播完时，Harness 检查上下文窗口、音频轮数与时长、视频轮数与帧数。任一项达到约 75% 时，按需分批摘要较早的历史并重建连接，尽量把最近被打断的原问题、已播原声和追问保留在一起。未配置窗口时按 65,536 个令牌估算。千问明确拒绝超长上下文且尚未输出时，压缩后最多重试一次。

**恢复期间继续采集。** 连接中断后最多连续重连三次。恢复时补传未提交的声音，重新检测话轮。还没发出的回答请求可以继续，新插话会撤销过时的请求。已发出但结果不明的请求不会自动重发。共享主屏时按预算在内存中保留最近 2 至 8 帧不同的画面，恢复时优先带上较新的参考帧。可能跳帧或看到旧画面，重要操作前请核实当前状态。挂断会丢弃尚未提交的缓冲内容。

**通话会持续上传周围的声音。** 建连会发送指令、工具定义和有效会话历史。已提交的原声、被打断时已播的回答片段保存在本机未加密的会话日志中。桌面帧不写入日志，也不会发给摘要请求。恢复、压缩和回填可能再次计费。

##### 手动录音和普通任务共享

按 **Alt+V** 开始一段原声。每包包含 40 毫秒的 16 kHz 单声道 PCM16，实际发送间隔取决于设备和网络。浮窗显示“实时”时可在 `status` 中看到 `live_audio: true`。建连时会发送系统指令（含个人指令、技能目录等）和工具定义。按 Enter 或点击发送后才提交音频、提供历史和附件并请求推理。停顿不会自动发送，也不会另开听写请求。

按 Esc 取消，或用 **Alt+R** 重录，旧连接会关闭，未提交的录音不会写入会话。暂停时断开连接，继续时会补传此前的录音。暂停时提交、录音中断线、输出预算收紧或需要先处理其他媒体时，可按本地完整录音重新发送，可能再次计费。只设置 `context_window` 时，开麦会按压缩阈值预留本轮输出空间。可用 `max_tokens` 指定输出上限。

唤醒产生的录音要等话轮服务接受或手动提交后才交给主模型。`/live` 共享任务使用同一个音视频缓冲区，期间的语音引导和回答在提交后单独传送。

| 需要看到的画面 | 操作方式 | 共享范围 |
| --- | --- | --- |
| 前台操作过程 | 内置主 Agent 调用 `computer_use`，例如 `{"actions":[{"type":"wait","ms":1500}],"observe":"live"}` | 仅在这批坐标操作前、期间和结束时采集所选显示器。结果交给下一次推理。后台任务、无障碍操作、子 Agent、MCP 和直接 `use` 命令不接收这路视频 |
| 整个任务的主屏变化 | 浮窗输入 `/live 观察进度条并报告结果`，或执行 `cyberhand-harness send --live-screen "观察进度条并报告结果"` | 本次请求持续共享主屏，包括工具执行和推理期间。此时不额外开启工具级视频。等待用户回答时清空并暂停，回答后重新采集。结束或停止后关闭，后续请求不继承 |

**共享会把整个选定屏幕发给当前部署，可能产生费用。** 连续采样目标为每秒一帧。普通任务通过 WebSocket 发送 JPEG 和用作时间基准的合成静音，无需打开麦克风。桌面预览的长边最多 1920 像素、短边最多 1080 像素，单帧最多 180 KiB，动作坐标仍以原屏像素为准。画面在操作中上传，模型在下一轮推理时判断结果。需要中途决策时请拆分动作批次。

普通任务每轮推理使用独立连接。根据上下文预算，本地内存为当前视频保留最多 2 至 8 帧，JPEG 合计最多 1,440 KiB。窗口满时优先保留参考画面、近期变化和最新帧。压缩只总结文字证据，待查看的画面在下一轮重新提供。重发可能再次计费，服务端缓存命中以实际回执为准。桌面帧不写入会话日志，也不会在重启后恢复。采样间隙和较早的细节可能丢失，关键结果请用新截图、控件状态或其他回执核实。

#### 整段和流式转写

选择模型时，录音结束后才上传。Harness 对 `deepseek-asr` 和语言模型听写按每段最多 120 秒处理，其他文件接口每次最多 10 分钟。长录音优先在接近上限的低音量位置切分，依次上传。全部成功后一次插入，可以一次撤销。省略 `transcription` 或设为 `null` 即可关闭。

**自定义接口**使用完整地址和存放密钥的环境变量名。请替换示例地址，并为该服务指定自己的密钥。此写法不读取 `auth.json`，不能同时指定 `model`。

```json
{
  "transcription": {
    "url": "https://speech.example.com/transcribe",
    "api_key_env": "TRANSCRIPTION_KEY"
  }
}
```

Harness 以 HTTP POST 和 Bearer 认证上传一个 `multipart/form-data` 的 `file` 字段，内容为 16 kHz 单声道 PCM16 WAV。接口应返回 HTTP 200 和 `{"text":"识别出的文字"}`。

**流式识别**可将上面的地址换成 `wss://speech.example.com/stream`，本机回环服务也可用 `ws://`。这是 CyberHand 的自定义协议。主模型支持原声时不会连接转写服务。手动转写从开麦时开始发送，启用自动话轮判断的唤醒录音在话轮服务接受后才送去转写。

1. 每段录音使用独立的 WebSocket，握手使用 Bearer 认证。首条文本为 `{"type":"start","format":"pcm_s16le","sample_rate":16000,"channels":1}`。
2. 随后逐帧发送小端 PCM 二进制数据，每帧 40 毫秒，最后一帧可以更短。服务可多次回复 `{"type":"partial","text":"当前整段假设"}`，后一次完整替换前一次。临时结果在光标处显示，也可移动光标或继续编辑。
3. 停止录音时发送 `{"type":"end"}`，服务返回 `{"type":"final","text":"最终文字"}`。最终结果可用 Ctrl+Z 一次撤销。取消录音直接断开。断线或丢帧时不会接受残缺结果，保留的录音可由用户再次提交转写。

转写只提交录音，不携带草稿、会话或附件。结果插入当前光标处或替换选区，**不会自动发送**。识别期间按 Esc 可取消，取消或失败时保留草稿。语音回答遵循相同规则。音频附件只作为附件处理，主模型不支持时提示并保留原输入，附件不会交给转写服务。

### 语音播报和语音唤醒

两项默认都关闭。把需要的字段合并到同一个 `app.json` 中。远端转写、语音合成和唤醒服务须使用 HTTPS 或 WSS，本机回环地址可用 HTTP 或 WS。

**语音播报**让主模型可以调用 `speak`。按[语音模型配置](#选择转写和播报模型)选择模型和音色，然后可以要求“请用语音回答”。语音提问无法播放时会显示文字问题。省略 `speech` 或设为 `null` 可关闭播报。

每次播报独立请求，只提交需要朗读的内容。Omni 模型还会收到一条照读指令，不会收到原会话或工具。它可能改写内容，需逐字朗读时优先选择专用合成模型。Chat Completions 播报请求 `audio.format: "pcm16"`，读取流式 `delta.audio.data` 或整包 `message.audio.data` 中的 Base64 音频。文字和推理片段不会播放。

支持裸 16 位小端 PCM 和 PCM16 WAV。裸音频默认 24 kHz 单声道，可通过响应头 `audio/pcm; rate=16000; channels=1` 等声明参数。WAV 按文件头播放。采样率范围为 8 至 96 kHz，双声道混合为单声道。单次最多播放 10 分钟。

**语音唤醒会持续监听麦克风，把疑似人声连同前后短暂的背景音发给指定的唤醒 API。** 本地按频段估算底噪，跳过部分静音、稳定嗡鸣和孤立敲击。背景对话、音乐、旁人的声音仍可能上传，请只在信任该服务时开启。一直有声时每小时约 115 MB 原始音频，另有网络协议开销。使用同机回环地址时，音频在本机传输。

唤醒 API 由用户自行准备。Harness 不附带、下载或启动语音模型。把示例中的地址和唤醒词换成你的服务实际支持的值。

```json
{
  "voice_wake": {
    "enabled": false,
    "url": "ws://127.0.0.1:8765/v1/wake",
    "keywords": "你好赛博"
  }
}
```

单个唤醒词直接填短语，多个可填数组，例如 `["你好赛博","Cyber Hand"]`。短语发音和识别由服务决定。配置后用 `/reload` 重读，在 `/settings` 里开启，或将 `enabled` 设为 `true`。唤醒使用 `/mic` 选择的设备。只要 Harness 常驻，输入框打开、收起或关闭、任务执行期间都可以监听。用 `/status` 查看状态。安静时会释放网络连接，本地保留短暂的起音缓冲，再次检测到声音后重连。关闭开关或用 `/quit` 退出可停止常驻监听。

说出唤醒词后，收起的输入框会展开。支持原声的模型会直接进入语音模式，显示实时波形和计时。已打开的文字框会原地切换，切回键盘即可继续编辑草稿。正在等待回答时，录音状态显示在对应问题的浮窗里。

| 已准备的服务 | 说出唤醒词后 |
| --- | --- |
| 仅唤醒 API | 打开输入框或正在等待回答的问题，开始录音，由你手动发送。主模型不支持原声且未配置转写时，只打开文字输入 |
| 唤醒 API 和话轮 API | 在 `voice_wake` 中加上 `"turn_url": "http://127.0.0.1:8765/v1/turn"`。由服务判断是否说完。原声模式自动提交独立录音，不附加草稿和附件。正在执行任务时作为引导，等待回答时作为回答 |

转写模式始终只把识别结果插入光标处，需手动发送。手动录音或唤醒后的指令录音接管麦克风，这段音频不会再发给唤醒服务。结束后自动回到待命。播报期间不接受唤醒触发的指令。手动选择答案、已暂停的录音不会被唤醒覆盖。Windows 和 X11 下双击 Esc 可取消自动录制的指令，任务执行期间沿用任务的停止规则。

**自备 API 的协议**

1. `url` 是 WebSocket 地址。每次连接先发送 JSON 文本 `{"keywords":["你好赛博"]}`，再按顺序发送 40 毫秒一帧的 16 kHz 单声道有符号 16 位小端 PCM 二进制消息，每帧 1,280 字节，不含 WAV 头。客户端必须提供 1 至 16 个不同的词，每个 1 至 64 个字符，无默认词。服务仅在命中时发送 `{"event":"wake","keyword":"你好赛博"}`，词必须与配置原文一致。
2. 配置了 `turn_url` 时，停顿后以 HTTP POST 提交本轮录音，格式为 `audio/wav`，采样规格同上。HTTP 200 的 JSON 布尔值 `true` 表示结束，`false` 表示继续。能判断说话对象的服务也可返回 `{"finished":true,"directed_to_agent":false}`。说完且面向 Agent 才接受，说完但与 Agent 无关则丢弃，尚未说完则继续听。说话恢复后作废旧判断。连续静音 8 秒、录音超过 30 秒或服务出错时丢弃本段，绝不自动提交。回答问题时如遇接口故障，原问题仍然保留，可以重新说唤醒词再答一次。
3. 可在 `voice_wake.api_key_env` 中填写存放 Bearer 密钥的环境变量名。共用密钥时，两个接口必须同主机名。待命连接中断后按 1、2、4 秒逐步延长间隔，最长 30 秒，恢复时只发送新音频。凭据或关键词被拒绝时暂停，请检查配置后用 `/reload` 重试。

唤醒词和话轮判断无法验证说话人身份。旁人或媒体声音也可能触发唤醒。需要在发送前确认内容时，请省略 `turn_url`。

## 单次操作与常驻服务

偶尔操作时直接运行 `cyberhand use screenshot`。没有后台时，当前进程完成动作后退出，不会自动启动服务。需要连续操作时，先在目标桌面启动后台。之后普通 `use` 命令会自动连接，返回的 `execution` 字段为 `once` 或 `daemon`。服务运行期间仍可用 `--once` 强制单次执行。两种方式共用任务记录和输入锁。

[屏幕批注](#屏幕批注)需要在命令退出后保留画面，默认按需启动桌面服务。只需短暂指示时可用 `--once annotate laser` 或为笔迹指定 `--duration-ms` 并加 `--once`。

```sh
cyberhand use --once screenshot
cyberhand use daemon start
cyberhand use daemon status
cyberhand use screenshot
cyberhand use --continue wait 100
cyberhand use daemon stop
```

重复启动会返回已有服务的 PID。停止服务会取消正在处理的动作，释放输入锁并断开所有长连接。只有找不到服务时，普通命令才会选择单次执行。服务忙、身份校验失败或响应丢失都会报错。已经发出的输入可能生效，重试前先观察桌面。

升级后，如果后台不支持当前的停止协议，`use daemon status` 会返回 `warning`。客户端在发送动作前就会拒绝这条连接。确认其他任务已经结束后，依次运行 `cyberhand use daemon stop` 和 `cyberhand use daemon start`。

### 高频调用

频繁启动 CLI 仍有进程开销。外部 Agent 可以在启动后台后保留一个 `cyberhand use connect` 子进程，通过标准输入逐行写入 JSON 字符串数组，参数与 `use` 后面的动作参数一致。读完一行 JSON 结果再发送下一条。关闭标准输入会结束这个连接，后台仍在运行。

```python
import json
import subprocess

with subprocess.Popen(
    ["cyberhand", "use", "connect"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    text=True, encoding="utf-8",
    creationflags=getattr(subprocess, "DETACHED_PROCESS", 0),
) as client:
    def action(*args):
        try:
            print(json.dumps(args), file=client.stdin, flush=True)
        except BrokenPipeError:
            # A stop during idle can leave the final receipt in stdout.
            pass
        line = client.stdout.readline()
        if not line:
            raise RuntimeError("CyberHand connection closed")
        result = json.loads(line)
        if result["status"] != "ok":
            raise RuntimeError(result.get("error") or result.get("message") or result["status"])
        return result

    shot = action("screenshot")
    print(shot["path"], shot["width"], shot["height"])
    action("--session", shot["session"], "wait", "100")
```

连接建立时不占用鼠标。Wayland 连接只保留本连接的门户授权，等待期间不持有键鼠锁。Windows 和 X11 第一次显示光标后，两条指令之间会保留光标和停止快捷键监听。坐标光标跟随实际指针，用户移动鼠标也会带着它移动。摘要模式在等待时显示“等待指令”。查询指针、显示器、窗口或控件不会清掉已有光标。查询结果里的 `cursor` 只描述本条指令。每行仍按自己的 `--session`、`--continue` 或客户端环境变量选择任务，默认新建。

坐标光标显示期间，其他客户端仍能查询桌面和操作独立的无障碍控件，但不能同时接管物理输入。关闭标准输入或断开连接会恢复系统指针并释放占用。若只想暂时让出鼠标，可发送 `["--no-cursor","wait","0"]`。下一次启用光标的动作会重新显示它。`cursor.required` 启用时只能通过结束连接让出坐标光标，或切换到无障碍操作。

调用方应检查每行的 `status`。用户按快捷键停止时，`use connect` 输出一条带有 `reason=user_stop` 的最终结果，丢弃预读的命令并结束连接。**等待输入时也可能主动收到这条结果**，此时结果中的 `session` 指向最后显示光标的任务。需要在思考期间立即响应停止的调用方应持续读取标准输出。常驻服务仍在运行。清空待执行队列，等用户明确允许后再建立新连接。

不要在连接中发送 `daemon`、`connect`、`--once` 或模型命令。单行和包含会话信息的 IPC 请求各限 512 KiB。旧版服务不支持保留光标时，`use connect` 会在发送桌面动作前提示重启。

示例在 Windows 上用 `DETACHED_PROCESS` 启动管道客户端，省去为它分配控制台的开销。此时控制台的 Ctrl+C 不会传给客户端。需要通过控制台中断当前动作时，去掉 `creationflags` 这一行并让客户端连接到当前控制台。

### 隔离与空闲行为

后台只接受本机连接。Windows 使用禁止远程访问的命名管道，核对用户、登录会话、完整性级别和提权状态。Linux 使用抽象 Unix 套接字，双方核对 UID。请在同一个配置目录和桌面环境中启动与使用服务。更换桌面会话或总线后重新启动服务。每次创建或恢复任务时，服务都会重新读取光标和停止快捷键设置。`pointer` 和 `list-displays` 跳过这一步。

同一用户、同一权限范围内的其他程序也能调用服务并操作桌面，任务 UUID 和调用方对话 ID 只用于选择任务。请在受信任的用户环境中运行。服务允许 32 个操作连接，另留两个短时连接用于查询和停止。空闲时不采集屏幕、不轮询指针。普通坐标命令结束时立即恢复系统指针，窗口和字体最多缓存 2 秒。`use connect` 等待指令时通过系统事件跟随鼠标。

## 截图与读图

外部 Agent 可将 `use screenshot` 返回的绝对路径 `path` 直接交给本机读图工具。`width` 和 `height` 是 JPEG 原图的像素尺寸。每次截图使用独立文件名，同一任务连续截图也不会覆盖上一张。

常驻服务通过本机 IPC 返回二进制 JPEG。客户端按自己的临时目录、工作目录和输出参数保存或编码图片，服务不接收输出路径。

在 Windows 上，服务首次读取小区域时直接在进程内采集。大图由同一个 CLI 可执行文件启动短时采集进程，连续请求复用该进程。空闲 500 毫秒后关闭管道并退出，让系统回收桌面映射和显卡驱动资源。首次大图因此包含进程启动开销。单次 CLI 和默认的 Rust 宿主都在进程内完成截图。

在同一显示器上连续截取相同尺寸的大图时，Windows 采集进程和 Rust 宿主先用 GDI。JPEG 字节数连续两次变化后，下一次请求会尝试 DXGI 桌面复制。移动截图区域时会重新校验坐标，复用已有缓冲区。Skydive 视频流也可使用 DXGI。只接受本次读取开始后提交的画面。没有新画面、只有指针变化、无法排除光标、输出不支持或设备失效时，通过 GDI 重新读屏。连续四次回退后，该采集器停止尝试 DXGI。显示器身份或布局改变会报错，需要重新选屏。

| 调用 | 保存方式 |
| --- | --- |
| `cyberhand use screenshot` | 在系统临时目录按任务保存 JPEG，返回 `path` |
| `cyberhand use screenshot --region 120 80 640 360` | 从桌面坐标 `(120, 80)` 开始，只采集 640×360 像素。可配合选屏、文件名或 `--base64` |
| `cyberhand use screenshot --output "review 1.jpg"` | 保存到指定的新文件，返回绝对路径。也可写成 `screenshot "review 1.jpg"` |
| `cyberhand use screenshot --base64` | 直接在 JSON 的 `jpeg_base64` 中返回图片，不写截图文件。适用于两端不共享文件系统的情况 |

默认目录在 Windows 上为系统临时目录下的 `cyberhand\screenshots\<任务 UUID>\`。Linux 使用 `$TMPDIR/cyberhand-<UID>/screenshots/<任务 UUID>/`，未设置 `TMPDIR` 时从 `/tmp` 开始。Linux 的专属目录和文件仅限当前用户访问。临时目录不可用时会报错，不会改写到项目目录。

CyberHand 不主动删除截图。系统可能随时回收临时文件，也可能长期保留。需要长期保存时用 `--output` 指定文件名，父目录必须存在，已有文件不会被覆盖。需要避免截图落盘时用 `--base64`，并避免记录标准输出。`exec` 内部的画面观察不写入截图目录。

### 把截图直接送回当前对话

支持 MCP 图片的 Agent 可以按需启动 `cyberhand mcp`，直接在当前工具结果中接收 JPEG。这个本地标准输入输出服务只提供 `list_displays` 和 `screenshot`。无需配置 CyberHand 模型、启动桌面常驻服务或改写宿主会话文件。图片会进入调用方的上下文，可能由宿主保存或发给其模型。仅向可信调用方开放。

在使用 `mcpServers` 的客户端中加入下列条目。建议把 `command` 写成可执行文件的绝对路径。Pi 可给条目加 `"exposure":"direct"`，让工具直接出现在模型的工具列表。

```json
{
  "mcpServers": {
    "cyberhand": {"command":"cyberhand","args":["mcp"]}
  }
}
```

Codex 的 `config.toml` 示例。最后一行适用于 X11。其他客户端若默认过滤桌面环境变量，也需要通过其环境转发设置传入当前会话的 `DISPLAY` 和 `XAUTHORITY`。自定义数据目录时让 CLI 和 MCP 使用相同的 `CYBERHAND_HOME`。

```toml
[mcp_servers.cyberhand]
command = "cyberhand"
args = ["mcp"]
env_vars = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_SESSION_TYPE", "CYBERHAND_HOME"]
```

- `screenshot({})` 读取主屏。`screenshot({"display":"ID","region":[120,80,640,360]})` 按选中屏幕的局部坐标取图。不指定屏幕时，区域按全桌面坐标解释。成功时第一块为图片，第二块为含 `origin`、`width`、`height`、`display` 和 `session` 的 JSON 文本。单张 JPEG 上限 32 MiB，宿主可能有更小的限制。
- 每次默认新建桌面任务。传 `{"session":"任务 UUID"}` 可继续指定任务，同一 UUID 也能交给 `use --session` 或 `exec --session`。MCP 进程忽略启动时的 `CYBERHAND_SESSION`。能识别调用方会话时可改用 `{"resume":true}`，例如 Codex 传入的 `threadId`。没有标识时请传任务 UUID，避免共享目录串话。
- `mcp --no-cursor` 和 `use --no-cursor screenshot` 在用户允许隐藏光标时支持不同任务并发只读截图。带坐标光标的操作和物理输入仍然独占。同一任务不能由多个调用同时写入。
- 若宿主不传图片块，改用上面的本机读图工具，或在调用端解码 `--base64`。不要把整段 Base64 当聊天文字，也不要向运行中的宿主 JSONL 追加记录。

在隔离 X11 桌面，以 Codex CLI、Pi、Claude Code、DeepSeek Harness、OpenCode 和 Gemini CLI 连接本地模型协议对端，已验证新建和恢复对话后各用一次工具把图片送入下一次模型请求。复现方法和各客户端配置见 [跨客户端测试](tests/agent_screenshot.py)。此测试核对实际发送的图片和会话归属，未评估模型的识图准确率。

### 局部截图

`--region X Y WIDTH HEIGHT` 由系统直接采集矩形内的像素。默认按全桌面坐标定位，允许负原点。指定 `--display ID` 时，`X Y` 从这块屏幕的左上角算起。宽高必须为正，矩形必须完整落在一块屏幕内。越界、跨屏或落入屏幕间隙都会报错。

返回的 `origin` 始终是图片左上角的全桌面坐标。将图片内的点加上 `origin`，即可用不带 `--display` 的 `move` 或 `click` 操作。继续使用同一个 `--display` 时，只需加上截取时传入的 `X Y`。例如，区域从屏内 `(120, 80)` 开始，图片中的 `(10, 20)` 对应屏内的 `(130, 100)`。

## 屏幕批注

`cyberhand use annotate` 在应用上方绘制，保留应用焦点和系统指针位置。用户可以直接点击笔迹下方的控件。要把线条画进应用内的文档，请使用 `use stroke`。

```sh
cyberhand use annotate arrow 150 240 350 280 --layer guide
cyberhand use --continue annotate text 120 200 --text "从这里开始" --size 20 --layer guide
cyberhand use --continue annotate copy 0 100 --layer guide --to-layer draft
cyberhand use --continue annotate move 20 -10 --layer draft
cyberhand use --continue annotate undo
cyberhand use --continue annotate list
cyberhand use --continue annotate clear
cyberhand use --once annotate laser 120 160 260 155 380 200 --duration-ms 850
```

首条命令返回 `session`。同一调用方可用 `--continue`，并行工作时建议用 `--session UUID` 明确指定隔离区。CLI 默认采用全桌面像素，`--display ID` 切换为屏内像素。单条笔迹必须落在同一块屏幕内。`list` 返回的点始终相对笔迹所在的显示器。

| 操作 | 用法 |
| --- | --- |
| 线条与区域 | `line`、`arrow`、`rect`、`ellipse`、`highlight`、`spotlight` 后跟两点。`path` 和 `polygon` 接收连续顶点。可选 `--color "#RRGGBB"` 和 `--width 像素`，矩形、椭圆和多边形支持 `--fill` |
| 文字、编号与贴图 | `text X Y --text "说明"`、`badge X Y --text 1`、`image 文件 X Y --scale 2`。坐标为左上角，字号用 `--size`。PNG 和 JPEG 等比缩放，整张图需放得下 |
| 激光笔与橡皮 | `laser` 沿路径移动并从起点逐段消退，默认 1200 ms，可设 100 至 10000 ms。`erase` 接受一个点或路径，`--width` 控制直径，只擦除同层较早的笔迹，可撤回 |
| 笔迹 | 从 `data.results` 或 `list` 取 ID。`delete ID` 删除，重画时加 `--id ID` 原位替换。`move DX DY` 和 `copy DX DY` 用一个或多个 `--id ID` 选择，也可用 `--layer 名称` 选择整层。移动保留 ID，复制返回新旧 ID 对照 |
| 图层 | 新名字自动建层，默认 `main`。`create`、`show`、`hide`、`raise`、`lower`、`remove-layer` 后跟层名。整层复制会新建图层，`--to-layer` 可指定新名称 |
| 历史 | `undo` 和 `redo` 作用于当前隔离区。`clear 层名` 清空该层，省略层名则清空当前画面。`stash` 暂存并撤下，`restore` 在空画面恢复最近一次暂存及其撤回记录 |

贴图可以直接使用已有文件。例如，在 PowerShell 中截取 120 × 80 像素的区域，将返回的图片按两倍大小贴到旁边，再移动贴图。看完后执行最后一行，只移除这张贴图。

```powershell
$shot = cyberhand use screenshot --region 120 80 120 80 | ConvertFrom-Json
$pin = cyberhand use --session $shot.session annotate image $shot.path 280 80 --scale 2 | ConvertFrom-Json
cyberhand use --session $shot.session annotate move 40 20 --id ($pin.data.results[0].id)
cyberhand use --session $shot.session annotate delete ($pin.data.results[0].id)
```

`annotate batch -` 从标准输入接收 JSON 数组，最多 256 条编辑，整批校验成功后一起显示。批量贴图在 `data` 中传入 PNG 或 JPEG 的 Base64，解码前的图片文件合计最多 8 MiB。命令行单张贴图由调用进程读取，服务只收到字节。`cyberhand use annotate --help` 列出全部参数。

```json
[
  {"type":"rect","points":[[100,90],[290,160]],"layer":"guide","color":"#1768DD"},
  {"type":"copy","layer":"guide","to_layer":"second","delta":[0,100]}
]
```

**安全停止与恢复**　在 Windows 和 X11，默认双击 Esc 会撤下该桌面上监听此手势的批注，保留持久笔迹。激光和限时笔迹不进入暂存。`cyberhand use annotate overview` 列出服务内的会话 ID、图层和数量。`stash-all` 暂存全部，`restore-all` 只恢复空闲画面，不覆盖已有笔迹。Wayland 需要合成器提供 layer-shell，不能全局监听 Esc，请用 `stash-all` 或 Harness 菜单。无合成器的 X11 用疏密条纹表示半透明区域。

**作用范围**　CLI 的 `use`、`agent` 和支持原生工具调用的图像模式 `exec` 共享桌面服务。主模型和子代理各用自己的会话 UUID，执行模型使用桌面任务 UUID。Harness 在进程内维护独立画面，用 `/annotations` 管理，也可执行 `chh annotate overview` 或 `chh annotate --session UUID undo`。截图时会排除当前控制器管理的批注。独立进程或其他屏幕录制工具仍可能看到画面。

批注、撤回记录和暂存只保存在内存中。每个隔离区最多 32 层、1024 条笔迹、64 步撤回和 8 次暂存。贴图共享解码后的像素。达到图片预算时，新贴图可回收本会话最旧的撤回记录，回执中的 `undo_evicted` 给出步数。退出 Harness 或停止桌面服务会释放对应的全部画面和暂存。

## 多显示器与坐标

`cyberhand use list-displays` 在 `data.displays` 中列出每块屏幕的 `id`、桌面原点 `origin`、像素宽高和主屏标记 `primary`。重新连接或调整布局后请重新枚举和截图。

`cyberhand use pointer` 在 `data.at` 中返回真实系统指针的全桌面坐标 `[x, y]`。指针位于某块屏幕时，结果还包含该屏的 `display`、`origin`、`width` 和 `height`。用 `cyberhand use --display ID pointer` 直接读该屏的局部坐标。指针不在指定屏幕时会报错，不会移动鼠标。

两种查询均可在其他任务占用鼠标时使用。查询不显示光标，不创建任务，也不影响 `--continue`。

| 调用 | 截图和视频 | 鼠标坐标 |
| --- | --- | --- |
| `use` | 默认截主屏 | 全桌面物理坐标，允许负坐标和跨屏拖动 |
| `exec` | 默认看主屏 | 仅使用当前画面的局部坐标 |
| `use --display ID` 或 `exec --display ID` | 指定屏幕 | 该屏左上角为 `(0,0)`，指针目标和拖动路径限于该屏 |

整屏截图的 `display` 和 `origin` 描述图片覆盖的屏幕。转为全桌面坐标时，把原点加到图片坐标上。例如，副屏原点为 `[2560,0]`，图中 `(128,144)` 对应全桌面的 `(2688,144)`。指定 `--display` 时直接使用整屏图中的坐标，无需自己加偏移或乘系统缩放比例。

```powershell
$screens = (& $ch use list-displays | ConvertFrom-Json).data.displays
$screen = $screens | Where-Object { -not $_.primary } | Select-Object -First 1
if ($screen) {
    $shot = & $ch use --display $screen.id screenshot | ConvertFrom-Json
    & $ch use --session $shot.session --display $screen.id move 128 144
}
```

选屏只对本次调用生效。用 `--session`、`--continue` 或长连接继续操作时，请再次传入 `--display`。坐标落在屏幕之间的空白区域会报错。限定单屏后，在滚动前应先把鼠标移到该屏的目标上。键盘输入仍发往系统当前焦点，选屏不会转移焦点或隔离应用。无障碍操作按窗口和控件定位，请使用 `--window-id` 或 `--app`。

Wayland 优先把逻辑原点为 `(0,0)` 的输出作为主屏，否则使用第一块输出。混合缩放时建议指定 `--display` 并按截图像素定位，无需自行除以缩放比例。目标坐标落在多个屏幕的像素范围内时，必须用 `--display` 指定目标屏幕。直连虚拟指针时，若换算后的逻辑坐标仍落在多块屏幕上，操作会在发送输入前被拒绝。门户提供 `mapping_id` 时，缩放屏幕上的绝对移动会通过同一份授权连接 EIS，按目标屏幕的输入区域换算坐标。如果无法确认指针所在的屏幕，用 `scroll DX DY --at X Y` 指明滚动目标。

显示器换位、插拔或改变缩放后，重新运行 `list-displays`。门户授权绑定到共享时的显示器。只有能确认原输出和视频流身份时，才能在换位后继续复用授权。若提示重新共享，请重建 `use connect` 连接或退出并重新启动 Harness。

X11 使用 RandR 1.5 枚举显示器。没有显式主屏时优先选择包含桌面原点的屏幕，再回退到第一块活动屏幕。缺少 RandR 1.5 时只能把整个 X11 根窗口当作一块屏幕。

## 把任务交出去，再接手

```powershell
$result = & $ch exec "在当前文档中找到交付日期，遇到需要判断的内容就交接" | ConvertFrom-Json
if ($result.reason -eq "user_stop") {
    $result
    return
}
if ($result.status -eq "handoff") {
    & $ch use --session $result.session screenshot
}
```

普通交接后，调用方可以读图并完成需要判断的步骤，再运行 `cyberhand exec --session <UUID> "继续核对交付日期"`。收到 `user_stop` 时，停止整个操作序列，包括后续截图，等待用户允许继续。

每个桌面请求向标准输出写一行 JSON。先看 `status` 再决定后续操作。创建或恢复任务后，结果包含 `session`、`input` 和 `cursor`。`pointer` 和 `list-displays` 直接返回观察结果，不创建或恢复任务。

委托结果还会报告 `model`、`transport`、`actions` 和 `frames`。HTTP 委托另有 `api` 和实际指定的 `effort`。发生上下文压缩时，`compactions` 给出本次委托成功保存的摘要次数。服务返回用量时，`usage` 汇总本次委托的模型用量，包括生成摘要和停止说明的请求。`input_tokens` 已包含缓存命中的 `cached_input_tokens`，无需相加。

| 状态 | 含义 |
| --- | --- |
| `ok` | 直接操作完成 |
| `done` | 执行模型报告任务完成 |
| `handoff` | 退出码为 0。先检查 `reason`，遇到 `user_stop` 立即停止。其他交接根据 `message` 判断需要处理的事项 |
| `error` | 失败，退出码非零。部分动作可能已经送达，先检查当前状态再决定是否重试 |

需要任务的操作默认新建独立会话。跨调用操作同一任务时，优先显式传递返回的 UUID。

- `--session <UUID>` 恢复指定任务。没有命令行选择器时，也可以用 `CYBERHAND_SESSION`。
- `--continue` 恢复当前调用方对话的最近任务。如果没有识别到调用方对话，则按当前目录查找。已识别对话但没有匹配记录时会报错，防止误接其他 Agent 的任务。
- 依次检查 `CODEX_THREAD_ID`、`CODEX_SESSION_ID`、`PI_SESSION_ID`、`OPENCODE_SESSION_ID`、`CLAUDE_CODE_SESSION_ID`、`GEMINI_SESSION_ID` 和 `DSH_SESSION_ID`。只有调用方确实传入这些变量时才可识别。嵌套启动多个 Agent 时，若继承了其他会话的标识，使用明确的 `--session UUID`。
- 同一任务同时只允许一个写入者。恢复时按本次参数和配置选择模型，之前的模型记录不会覆盖当前选择。

### 长任务与上下文压缩

`exec` 每轮推理都在请求末尾的 `<runtime>` 中提供本地时间、轮次、耗时、当前上下文估算和本次委托累计用量。配置了 `context_window` 时还会给出占用百分比，已知各类用量的单价时会估算费用。重试不增加轮次，压缩不清零用量。通过 `--session` 恢复或由主模型调用 `computer_exec` 时，轮次和费用按本次委托重新计算。

即使本轮没有请求截图，执行模型也能看到状态。状态随当前画面或控件树一起替换，不改写系统提示和历史前缀，也不写入会话日志或摘要请求。实时 JPEG 只在触发推理的帧上附带状态。Skydive 由服务端管理上下文，CyberHand 随新命令的回执提供时间、已配置的窗口大小和服务端可选的帧级用量。帧级用量不能推算当前上下文占比或累计费用。

HTTP 模式按模型的 `context_window` 自动压缩。建议填入实际部署的窗口大小。未声明时，CyberHand 用 65,536 token 做本地估算。每轮根据最近一次请求的用量和新增内容估算，不累加历次账单。通常为回答预留 16,384 token，压缩时尽量保留最近约 20,000 token。小窗口分别将这两项限制在窗口的四分之一和三分之一以内，另外为当前观察留出空间。

接近上限时，CyberHand 把上一份摘要和更早的文字事件发给同一模型更新摘要。摘要请求没有工具和画面，可能产生额外费用。当前指令保留原文，切分时将同一轮的全部原生工具调用、桌面动作和回执放在一起。后续按观察模式重新获取控件树或画面。模型摘要可能遗漏细节，关键数据可写入任务笔记。

服务明确报告超窗，或在接近窗口上限时提前截断输出，且本次推理尚未执行动作时，CyberHand 可压缩后再请求一次。实时 JPEG 和 Skydive 的在线上下文由服务端管理。重新连接时，本地优先传入原始目标、最近摘要、尚未压缩的用户修正和异常记录，再用剩余空间补最近操作。必要信息放不下时会报错。

### 暂时性故障重试

`exec` 的 HTTP 推理、内置 Agent 和摘要生成共用重试策略。遇到暂时性网络故障、限流或服务过载，每次推理初次请求后最多重试 10 次。前三次立即重试，此后依次等待约 1、2、4、8、16、32 和 60 秒。服务要求等待更长时间时遵守其下限，超过 60 秒则直接报错。停止任务可以打断等待。

凭据错误、额度耗尽和不合法的工具参数不会触发自动重试。已消费实时动作行或操作可能已送达时，不会自动重放该轮。手动 `/retry` 与 `/continue` 一样，从停止的会话继续。

### 会话文件

每个任务在配置目录中有一份 `sessions/<UUID>.jsonl`。新文件的首行包含 `version: 2`、任务 ID、创建时间、调用方和工作目录。其后每行是一个事件，`id` 为该行在原始 UTF-8 文件中的字节偏移，`timestamp_ms` 为 Unix 毫秒时间戳。`role` 和 `text` 记录事件类型和文字，`details` 可包含模型、用量和调用关联信息。原生工具的 `assistant` 和 `tool` 事件通过本地 `details.call_id` 配对。同一轮有多个调用时，各条 `assistant` 记录共享 `details.batch_id`，只有第一条记录用量。开始执行前先写入整组调用意图，动作和回执按实际完成顺序追加。恢复时，缺少回执的调用会标记为结果不确定。会话按单条时间线追加，手动改写内容或转换换行符会使偏移失效。

压缩只追加 `compaction` 事件，原始记录仍在磁盘上。恢复时使用初始目标、最新摘要、从 `details.first_kept_id` 开始保留的事件和摘要之后追加的事件。边界指向摘要自身时，摘要之前没有需要保留的事件。恢复不会执行日志里的动作。上次委托缺少最终回执时，模型会收到先核对结果的提醒。

只支持 v2 日志。会话列表和 `--continue` 会跳过版本不符的日志，显式指定其 ID 会报错。读取事件时会核对 `id` 与实际字节位置。事件缺少 ID、位置错误或中段 JSON 损坏时会报错。

如果最后一个完整事件仅缺换行，下一次打开时会补齐换行。若写入中断留下半条 JSON，会先把残片另存为同目录的 `.partial` 文件，再记录中断。

压缩减少发送给模型的内容，磁盘日志仍会增长。`exec` 恢复时会顺序校验日志。超过 64 KiB 的事件流先在内存中建立临时偏移索引，再加载保留范围内的事件。`use` 的普通动作只检查文件头尾，需要显示标题时会另外查找初始目标。

## 内置 Agent

`agent` 每次处理一条用户请求。先用 `cyberhand models` 查找具有文字输入、文字输出和工具调用能力的模型。用 `--model` 或 `config.json` 中的 `agent.model` 指定主模型，省略时不会借用 `exec.model`。推理强度依次取 `--effort`、同一模型的 `agent.effort` 和模型的 `default_effort`。

```sh
cyberhand agent --model opencode-go/deepseek-v4.1-flash --no-shell "核对订单金额" "@订单 明细.csv"
cyberhand agent --model opencode-go/deepseek-v4.1-flash --no-shell --continue --output report.md "把差异整理成 Markdown 报告"
```

每个主会话分配一个持久工作目录，默认位于 `~/.cyberhand/agent/workspaces/<主会话 UUID>/`。设置 `CYBERHAND_HOME` 可更换存储根目录。目录在文件工具、Shell 或 MCP 首次需要时创建。子代理与主模型共享文件，恢复会话沿用原目录。CLI 返回的 `workspace` 是该目录的绝对路径，`files` 列出模型在交接时指定的成果文件。启动目录用于解析相对附件路径和匹配 `--continue`。

**文件工具默认使用 `agent.file_access: "full"`。** `read`、`write` 和 `edit` 可以访问当前用户有权限操作的普通文件，包括其他目录的文件。相对路径从会话工作目录解析。写入时父目录须已存在。内置 Skill 和 CyberHand 管理的会话日志只读。

在 `config.json` 中设置 `{"agent":{"file_access":"workspace"}}` 可将文件工具、Show 文件和普通交付限制在会话工作目录内。`read` 还可以读取自己的会话日志、自己直接创建的子代理日志、列出的 Skill 和同目录资源。此设置对子代理同样生效。它不会限制 Shell、MCP 或桌面操作。

要把单个成果保存到指定位置，使用 `--output FILE`。相对路径从启动目录解析，父目录须已存在。即使使用 `full`，导出也只接受一个工作区文件。任务完成时，CyberHand 将它复制到新路径，保留工作区原件，在 `files` 中返回导出路径。导出不会覆盖已有文件。未完成的交接和用户停止都不会导出。

可选的个人指令文件位于 **`~/cyberhand/AGENTS.md`**，目录名没有前导点，与 `CYBERHAND_HOME` 无关。使用 UTF-8，最多 4 MiB。文件缺失或仅含空白时跳过。每次请求读取一次，子代理共享同一份指令，恢复会话时重新读取。CyberHand 不会创建该文件或扫描启动目录里的项目指令。

主模型和子代理各自收到模型能力、环境信息、工作目录、自身会话 ID 和 JSONL 日志路径。系统提示在本次请求内保持稳定，时间、轮次、耗时、上下文估算和本次请求累计用量随每轮更新。已配置所用各类 Token 单价时还会估算费用。模型自行选择工具，纯文字任务无需观察桌面。

**Shell 默认开启，具有当前系统用户的权限。** `--no-shell` 对本次主任务和子代理都生效。要一直关闭，请设置 `agent.shell` 为 `false`。每次恢复任务都会按当前参数和配置重新选择权限。关闭 Shell 后仍可使用文件、桌面和已配置的 MCP 工具。工作目录不能隔离 Shell 或 MCP 进程的系统权限，请检查允许启动的程序。

以下是 CLI 和 Harness 共用的默认工具设置，合并到 `config.json` 的 `agent` 中即可。

```json
{
  "agent": {
    "shell": true,
    "shell_program": "auto",
    "file_access": "full",
    "max_subagents": 4
  }
}
```

推荐使用 Bash 或 PowerShell 7。设为 `auto` 时，Windows 依次查找 Git Bash、PowerShell 7、Windows PowerShell 和 cmd。Linux 优先使用 Bash，找不到时使用 sh。每次请求开始时确定解释器，向主代理和各层子代理提供同一路径。命令失败不会自动换解释器重跑。

也可把 `shell_program` 指定为 `git-bash`、`pwsh`、`powershell`、`cmd`、`bash`、`sh` 或可执行文件绝对路径，例如 `"D:\\Git\\bin\\bash.exe"`。路径中不要附加参数。自定义解释器按文件名识别 PowerShell 和 cmd，其他程序须支持 `-c`。指定的程序不可用时会在请求模型前报错，可用 `--no-shell` 跳过。

### 附件与语音指令

正文中的 `@路径` 自动读入本地文件。带空格的路径可将整个参数写成 `"@目录/文件 名.png"`。用 `@@` 保留字面量 `@`，邮件地址中的 `@` 无需转义。UTF-8 文本文件按附件传递，图片、音频和视频由程序读取原始字节并在请求时编码为 Base64。

```sh
cyberhand agent "比较 @before.png 和 @after.png 的差异"
cyberhand agent "这段音乐用了哪些乐器？" "@song.wav"
cyberhand agent --voice request.wav
```

普通附件需要配合文字任务。**附件标记不会限制工具权限**，模型仍可能误执行录音中的指令。请只在可信环境中处理音频。

使用 `--voice` 或 JSON 的 `"voice": true` 把单段音频作为用户指令，此时不能再附文字或其他附件。语音说明紧挨着对应的录音，后续单独上传的音频仍是附件。CLI 不录音、不调用转写服务。

其他程序可用 `cyberhand agent --json` 从标准输入提交一条 UTF-8 JSON 消息。`content` 保留输入顺序，文字里的 `@` 不展开。每个附件可用本地 `path`，或同时给出 `type`、`mime` 和标准 Base64 的 `data`，两种来源互斥。

```json
{
  "content": [
    {"type": "text", "text": "核对这段录音与会议纪要的差异"},
    {"type": "audio", "path": "meeting.wav"},
    {"type": "text", "path": "minutes.md"}
  ]
}
```

在 PowerShell 中用 Base64 发送纯语音指令时，可直接读取已有的 WAV 文件。

```powershell
$audio = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Resolve-Path request.wav).Path))
@{ voice = $true; content = @(@{ type = 'audio'; mime = 'audio/wav'; data = $audio }) } |
    ConvertTo-Json -Depth 4 -Compress | cyberhand agent --json
```

每条消息最多 64 项，解码后合计最多 32 MiB，标准输入 JSON 上限 48 MiB。图片支持 JPEG、PNG、WebP 和 GIF。`openai-completions` 适配器可发送 WAV、MP3 音频及 MP4、WebM、MOV 视频。`openai-responses` 适配器可发送 WAV、MP3、OGG、WebM 和 MP4 音频。`anthropic-messages` 适配器目前只发送文本和图片。实际可用模态还取决于所选部署的 `input` 声明和接口实现。

任何一项模态不支持时，整条请求在创建会话和调用模型前被拒绝。`error=unsupported_modality` 给出 `model`、从零开始的 `index`、`modality` 和 `supported`。不会删去附件、切换模型或自动转写。Rust 宿主可用 [`cyberhand::agent::run`](src/agent/mod.rs) 传递 `Message` 和包含原始字节的 `Part`，本地路径由宿主自行读取。

交互式宿主使用 [`cyberhand::agent::run_interactive`](src/agent/mod.rs) 和 [`Interaction`](src/agent/interaction.rs)。宿主收到 `Ready` 后保存会话 ID，确认接收才开始执行。`Control::steer` 发送本次任务的补充指令，`Control::stop` 取消整组任务。`Present` 携带呈现内容和一次性回答通道。`Stopped` 表示可以关闭问题和音频，等待运行函数返回后才能重新打开会话。

### 工具、子代理与结束条件

| 工具 | 用途 |
| --- | --- |
| `computer_use` | 主模型直接观察桌面或执行一批有序动作。坐标相对选定屏幕，默认主屏。同一批次只用一种输入方式，可在末尾取图或读取控件树 |
| `annotate` | 在当前会话中[批注屏幕](#屏幕批注)。`edits` 接受一组编辑，默认主屏。图片来源可选 `path` 或 `"screenshot":true` 复用本次任务最近一次静态截图。文件权限与 `read` 一致 |
| `computer_exec` | 仅在配置了 `exec.model` 时提供。把目标交给执行模型。提供 `window_id` 或 `app` 时默认无障碍操作，否则默认使用坐标。可显式指定 `input` |
| `read` | 列出目录，读取 UTF-8 文本、图片、音频或视频。文本每页最多 24 KiB，使用返回的 `next_offset` 继续读取。日志默认展示录音信息，可[按事件 ID 回听当前会话原声](#原声历史) |
| `write`、`edit` | 在文件权限范围内创建或覆盖文本文件、替换唯一匹配的文本 |
| `shell` | 在会话工作目录用所选解释器执行命令。前台和后台默认都在 60 秒后超时，长命令可显式给出 `timeout_s`，范围为 1 至 4294967295 秒 |
| `subagent` | 用 `start` 分派任务，可指定模型或用 `resume` 续接子会话。用 `send` 向运行中的子代理追加指示。子代理也能继续分派 |
| `wait` | 不带参数，任一后台任务或子代理结束就返回其 ID 和结果。没有未收取的任务时立即返回 `idle` |
| `stop` | 用 `id` 停止当前模型发起的任务及其后代 |
| `websearch`、`webfetch`、`mcp` | 按配置检索、读取网页或调用外部工具，见下文 |
| `compact` | 单独调用。空参数按默认规则压缩，`prompt` 补充摘要重点，`summary` 直接提交摘要并跳过摘要推理。两字段互斥，自动压缩仍然有效 |
| `handoff` | 单独调用，提供 `completed` 和完整的 `text`。可用 `files` 列出成果文件。已完成返回 `done`，需要用户补充或接手返回 `handoff`。普通文字回复不会结束任务 |

工具失败时先看 `error` 和可选的 `message`。桌面操作的 `executed` 表示已完成的动作数，`failed_index` 从 0 开始。动作可能已经部分生效，尤其是操作成功后截图失败时，应先重新观察目标。`truncated: true` 表示只返回了部分内容。单条工具回执最多 64 KiB，Shell 的标准输出和错误输出各保留前 16 KiB。子代理报告过长时，可以用 `read` 和返回的 `session` 分页查看原文。

`read` 与附件使用相同的媒体格式和模型能力检查。WebM 默认为视频，音频 WebM 可指定 `"modality": "audio"`。同一轮读取的媒体按工具调用顺序交给下一次推理，合计最多 32 MiB。模型或协议不支持该模态时，工具返回 `unsupported_modality`、模型、请求模态及实际可用列表。模态可用但协议不接受该格式时返回 `unsupported_media_format`。其余读取仍可成功，程序不会自动转写、抽帧或更换模型。

在 `config.json` 中用 `{"agent":{"max_subagents":4}}` 设置每次请求的子代理并发上限。所有层级共享名额，默认 4 个，主代理不占名额。设为 `0` 会关闭 `subagent`。名额用完时，新分派立即返回提示。各层只能管理自己启动的任务，停止一个子代理会一并停止它的所有后代，其他分支继续运行。

子代理启动后返回本次任务的 `id`、跨任务保留的会话 ID `session` 和 JSONL 绝对路径 `session_log`。例如，父代理分派核对账单的任务后，可以按以下方式继续。

| 目的 | 模型工具调用 |
| --- | --- |
| 开始核对 | `subagent({"action":"start","task":"核对本月账单"})` |
| 运行中补充要求 | `subagent({"action":"send","id":"任务 ID","task":"把税费单列"})` |
| 查看历史，包括压缩前的记录 | `read({"session":"会话 ID"})` 或 `read({"path":"日志路径"})` |
| 结束或停止后继续 | `subagent({"action":"start","resume":"会话 ID","task":"再核对退款"})` |

`resume` 只接受当前会话直接创建的子会话。运行中重复恢复会报错并指出应使用的任务 ID。续接时工作目录、历史和桌面指针记录保留，默认沿用子代理上次的模型和推理强度，也可以用 `model` 改选模型。文件、Shell 和 MCP 设置以本次配置为准。每次启动都会分配新的任务 ID，旧 ID 无法停止新任务。子代理独立更新运行状态、重试和压缩，通过 `handoff` 将报告交给父代理。

每次 `shell`、`computer_use`、`computer_exec` 调用都有独立的任务 ID。默认等待调用完成，设置 `"background": true` 则先返回 `id` 和 `running`，模型可继续处理其他工作。子代理启动后始终在后台运行。模型无需轮询，任务结束后会在两轮推理之间自动收到一次报告。主动调用 `wait({})` 时，最先完成的任务通过工具返回。任务失败、超时也会唤醒等待。结束前须收齐报告或停止剩余任务。

例如模型可以调用 `shell({"command":"cargo test","background":true,"timeout_s":1800})`，在测试期间读取文件，再调用 `wait({})`。如需取消，向 `stop` 传入 `{"id":"启动时返回的任务 ID"}`。任务 ID 仅属于发起它的模型和本次运行。恢复会话不会重启后台进程，桌面会话 ID 也不能用于停止某一次操作。在 Windows 和 X11 上，双击 Esc 仍用于停止整组桌面任务。

两个桌面工具按 `pointer_id` 共享操作记录，默认名为 `main`。同一模型可以用不同的指针名和不同的 `window_id` 并行操作多个窗口的无障碍控件。例如用 `notes` 和 `sheet` 分别获取两个窗口的 `snapshot`，随后用各自的指针名和返回的 `ref_id` 操作控件。两者的引用、颜色和历史各自独立，摘要和恢复会话会保留指针名。每个会话最多保留 64 个名称，每个名称限 1 至 48 个英文字母、数字、下划线或短横线。

同名指针按调用顺序操作。无障碍操作目标相同或无法确定窗口是否独立时也按顺序执行。坐标操作共用一个系统指针和键盘，切换焦点会占用同一输入锁。前台截图会让模型先查看画面再继续操作。每个模型可同时运行四个后台 Shell 和四个后台桌面任务。子代理各自管理会话和压缩。独立读取和网页请求每组最多并行四项。文件修改与其他文件访问按顺序处理。

桌面工具出错时，`error_code` 说明原因。能定位到具体操作时，`failed_index` 标出它在批次中的位置，从 0 开始，末尾的观察也占一项。`executed` 只计已完整送达的操作，缺失时数量未知。即使为 0，当前手势也可能已部分生效。比如点击成功后截图失败，只需重新截图，避免重复点击。错误码和位置会随工具回执写入会话，不记录引起冲突的按键。

`agent --session <UUID>`、`agent --continue` 和 `CYBERHAND_SESSION` 选择主会话。主会话保存在 `agent/sessions/`，子任务保存在 `agent/children/sessions/`。结果中的 `session` 是主会话 ID，`pointers` 将使用过的指针名映射到桌面任务 ID，`desktop_session` 对应其中的 `main`。这些桌面 ID 可交给 `use --session` 或 `exec --session`。恢复会话不会重放已经发出的动作。普通附件不会随历史重新发送，需要再次查看时请重新附上。

工具开始执行前会写入调用意图。进程在执行中退出时，缺少整组回执的操作可能已经生效。恢复时先核对文件或应用状态，再决定是否重试。已经写完的子代理报告会补入主会话。Shell 命令以非零状态退出时，回执标为 `failed`，并保留 `exit_code`。命令正文和输出不写入工具日志。

### 连续对话与缓存

文字和语音共用系统提示。每条新指令、工具结果和回答按顺序追加，时间、用量和临时观察放在末尾更新。这样服务端可以复用相同的请求前缀。实际命中量以服务商返回的 `cached_input_tokens` 为准，不能从请求大小推算。

回答问题时，文字、所选选项或原声会单独写入会话。图文和播报共用同一个问题时只保存一次回答。即便随即停止，恢复后也能看到已接收的回答。自动压缩期间到达的子代理结果和新引导会在下一轮推理前再次收取，首次送达前不会被摘要替换。

Harness 在同一进程的固定会话中保留最近一次压缩后仍有效的工具调用和结果，包括供应商要求随请求回传的推理数据。这部分只在内存里，按估算的 8 MiB 预算优先保留最早的消息。停止后继续仍可复用。重启、切换会话、更换模型或账号、修改系统提示或工具定义、从其他进程改写会话，都会使这份内存记录失效。CLI 跨进程继续、未保留的工具记录和上述失效情形都使用日志中的精简回执。压缩或临时附件过期也会改变可复用的前缀。

### 固定会话的闲时压缩

使用 `/context` 查看最近的上下文估算与压缩安排，`/usage` 查看请求用量。用 `/compact` 主动压缩，也可以写 `/compact 保留订单号和未处理事项`。运行中的任务在工具完成后、下一轮推理前压缩。如果模型先正常结束任务，Harness 在后台完成已排队的压缩。停止任务会取消仍在排队的请求。单独压缩时，用 `/stop` 或托盘的“停止会话压缩”取消当前压缩。

`chh status` 的 `compaction_state` 表示本次压缩的进度。排队（`queued`）和执行中（`running`）时 `compacting` 为真。结束后可区分已写入摘要（`completed`）、未改动（`unchanged`）、已取消（`cancelled`）和失败（`failed`）。仅凭日志里已有摘要无法判断最近一次压缩是否成功。

闲时压缩只在 Harness 中可用，默认关闭。先在 `models.json` 的模型条目中填写服务商的缓存有效期，例如 `"cache_ttl_minutes": 60`。然后在 `app.json` 中加入以下设置。空对象 `"idle_compact": {}` 使用相同的默认值。

```json
{
  "idle_compact": {
    "before_minutes": 5,
    "min_tokens": 16384,
    "allow_cache_ttl_under_10_minutes": false
  }
}
```

按上例，固定会话的最近一次请求结束后，上下文达到 16,384 token、模型和推理强度未变，Harness 会在第 55 分钟至第 60 分钟前的空闲时间尝试一次。收到新任务时让用户请求优先。缓存已经过期、会话已压缩或模型没有填写有效期时跳过。摘要请求可能产生费用，服务端实际的缓存命中情况取决于服务商。

**缓存有效期短于 10 分钟时默认跳过。** 只有显式设置 `"allow_cache_ttl_under_10_minutes": true` 才允许这类模型参与。提前量必须为正且严格小于有效期。例如有效期为 5 分钟时可以把 `before_minutes` 改为 2，仍然需要达到 `min_tokens`。删除 `idle_compact` 或设为 `null` 可关闭闲时压缩。

### 原声历史

CLI 和 Harness 将已提交的原声按顺序放在会话中。语音回答紧跟对应的一组工具结果，后续调用工具不会改变它的位置。普通音频附件、截图和 `read` 的媒体结果不进入原声历史。停止时的收尾请求只包含文字。

提交的原声直接写入 `~/.cyberhand/agent/sessions/<会话 UUID>.jsonl`。每条语音事件的 `base64` 字段保存原始音频，`details.speech` 记录 MIME 类型、字节数和 SHA-256。**日志未加密，分享文件也会分享其中的全部录音。** Harness 每分钟原声约占 2.56 MB。备份会话和录音只需原样复制 JSONL，保留文件名和字节内容。重新排版或转换换行符会改变事件偏移。

压缩只追加 `compaction` 事件。生成摘要时，仅向当前模型提供归档段需要的原声。模型直接提交 `compact.summary` 时，以它提交的摘要为准。恢复时使用摘要和保留的近期消息，归档录音仍在日志里，后续请求不会自动重发它们。

Agent 可先用 `read` 查看当前会话日志。文本视图省略音频正文，按 `next_offset` 翻页。要回听某一段，将 `path` 设为同一日志路径，`modality` 设为 `audio`，`offset` 设为带有 `details.speech` 的事件的 `id`。这段录音会作为临时媒体送给当前模型。读取时会检查模型和协议是否支持该格式，并核对长度与校验和。

遇到 `unsupported_modality` 且 `source` 为 `history` 时，请改用兼容模型或新建会话。尚未压缩的原声缺失或损坏时，CyberHand 会在发送请求前报错。请从备份恢复 JSONL，或在 Harness 中用 `/new` 新建会话。

### 搜索、MCP 和 Skill

在 `models.json` 的具体模型上设置 `"web_search": true` 可启用该部署的服务端搜索。Chat 直连 `api.deepseek.com` 使用 `deepseek_web_search`，其他 Chat 地址使用 `web_search_options`。主模型和子代理分别按自身配置选择。仅在未声明该能力且设置了 `agent.search` 时才提供外部 `websearch`。原生搜索失败不会自动改向另一家服务发送查询。

返回的 `sources` 汇总本次任务中主模型和已返回的子代理从服务和网页工具获得的网址，去重后最多 128 条。`usage.web_search_requests` 和 `usage.web_fetch_requests` 只统计主模型服务端明确上报的调用，未上报或为零时省略。子代理和独立的网页工具另计。网址数量不能推算费用，实际费用以各服务商账单为准。

`webfetch` 可直接打开网址。默认只获取公开 HTTP(S) 地址的文本内容，逐次检查重定向，响应上限 2 MiB。设置 `agent.fetch` 后，网址交给指定服务读取。

直连 DeepSeek 时，`agent.search` 和 `agent.fetch` 的 `base_url` 都可以填 `https://api.deepseek.com`，分别请求 `/v1/tools/search` 和 `/v1/tools/fetch`。使用兼容网关时，填工具目录的地址，CyberHand 只追加 `/search` 或 `/fetch`。两项服务各自指定密钥环境变量，不会借用模型凭据。

分页时使用原始网址并将 `next_offset` 传回 `offset`，后续页只读当前任务的内存快照。读完、任务结束或超出保留上限后快照失效。每个 Agent 同时最多保留 32 篇、合计 4 MiB 正文。省略偏移或传 0 会重新请求，外部服务可能按次收费。

以下是可合并到 `config.json` 的扩展示例。仅配置确实可用的服务和目录。

```json
{
  "agent": {
    "model": "opencode-go/deepseek-v4.1-flash",
    "effort": "high",
    "shell": false,
    "search": {"base_url": "http://127.0.0.1:8001", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "http://127.0.0.1:8001", "api_key_env": "FETCH_KEY"},
    "mcp": {"catalog": {"description": "Look up product details", "command": "/opt/catalog/bin/server", "args": ["--stdio"]}},
    "skills": ["skills"]
  }
}
```

MCP 通过标准输入输出通信，系统提示只列服务名称和可选的 `description`。首次查询工具时才在会话工作目录启动进程。模型先用 `{"server":"catalog"}` 取得分页合并后的目录，再用 `{"server":"catalog","tool":"lookup","arguments":{"id":"7"}}` 调用。服务提供的同名工具无法替换内置工具。MCP 进程拥有当前用户权限，即使关闭 Shell 也只应配置可信服务。

工具返回的图片和音频按顺序送入下一次模型请求。它们与本轮其他工具的媒体合计最多 63 项、32 MiB。任一项不受支持时，整次工具回执的媒体被拒绝。音频作为附件处理。服务标记的失败会记入工具回执。超时或断线后需重新查询目录，先核实外部操作是否已生效，CyberHand 不自动重放工具。

`skills` 的相对路径从配置目录解析，支持直接指向包含 `SKILL.md` 的目录或它的上一级目录。启动时只向模型列出路径及文件头的 `name` 和 `description`，正文按需读取。

## exec 的任务记忆

执行模型可以按需在当前任务中记下跨页面信息、计划和进度。首次使用记忆工具时，CyberHand 在配置目录中打开 `sessions/<UUID>.sqlite`，与操作记录 `sessions/<UUID>.jsonl` 分开。恢复时只自动提供根目录的第一页，模型按需读取正文。新任务不会继承其他任务的笔记。`use` 不打开记忆数据库。

以下工具供执行模型调用。路径指向数据库里的文本笔记，区分大小写，使用 `/` 分隔，根目录写作 `.`。目录名末尾的 `/` 可保留，例如 `read` 列出的 `orders/` 可以直接传给 `move`。工具不访问这些名字对应的本机文件。

| 工具 | 参数和行为 |
|---|---|
| `read` | 用 `path` 读取笔记或列出一层目录。每页最多 2,048 个 Unicode 字符或 32 个目录项 |
| `write` | 用 `path` 和 `content` 创建或覆盖笔记，自动形成父目录。每篇正文上限为 256 KiB |
| `edit` | 在 `path` 中将唯一匹配的 `old_text` 替换为 `new_text`，按字面匹配 |
| `glob` | 用 `pattern` 匹配路径。例如 `*.md` 只查根目录，`**/*.md` 同时查子目录 |
| `grep` | 用 `pattern` 正则按行查正文。可用 `glob` 限定路径，返回路径、从 1 开始的行号、摘录及其字符偏移 |
| `move` | 用 `from` 和 `to` 移动或重命名笔记或目录。目标已存在时保留原内容并报错 |
| `delete` | 删除 `path` 指定的笔记。删除整个目录须提供 `recursive=true` |
| `handoff` | 结束执行并在 `text` 中说明结果。`completed=true` 对应 CLI 状态 `done`，`false` 对应 `handoff`，由调用方决定下一步 |

`read`、`glob` 和 `grep` 的结果带有 `next_offset`。有下一页时，使用相同参数并将该值作为 `offset` 传入。目录和检索按结果条数计，正文按字符计。比如查某批笔记里的发票，可用 `grep` 传入 `{"pattern":"发票","glob":"orders/**/*.md"}`，再把命中项的 `path` 和 `offset` 交给 `read` 查看上下文。

### 同一轮调用多个工具

Chat、Responses 和 Anthropic 都支持一轮返回多个原生函数调用。每轮最多接受 64 个调用，`exec` 最多同时调度 4 个，结果按模型给出的顺序返回。流式响应必须完整结束才会执行原生调用。重复的调用 ID、无法确定归属的分片或不完整的参数会使整轮原生调用失效。

- `computer` 可以和独立的记忆操作同时执行。同一目标的桌面操作按顺序执行。不同任务仍可并行操作各自的无障碍目标，物理输入和焦点变更共用输入锁。
- 只读查询可以并发。修改笔记时，与同一路径、父子目录或移动前后路径相关的操作按顺序执行。`glob`、`grep` 和根目录列表会等待之前的写入。不同路径可独立调度，SQLite 写事务仍逐个执行。
- 每次 `computer` 调用接受 1 至 32 个有序动作。需要根据中间结果作决定时，先等下一轮观察。按需截图可以跟在操作之后，同轮最多请求一张，后续桌面动作须等到新画面。图片只发送一次，同轮其他工具的结果仍保留。验证完成后单独调用 `handoff`，其后的调用不会执行。
- 移动笔记用 `move(from, to)`，移动鼠标用 `computer` 的 `{"actions":[{"type":"move","at":[x,y]}]}`。记忆操作和 `screenshot` 请求不计入桌面动作数。

执行前会检查同一轮桌面动作的格式、坐标、按键或当前控件引用。任何一批动作未通过这些检查时，本轮桌面动作都不执行，独立的记忆操作仍可执行。模型会收到 `executed: 0` 和纠正提示，单个动作的问题会标出从零开始的数组下标。连续三轮出现被拒绝的 `computer` 调用时，`exec` 返回 `handoff`。

使用原生函数调用时，键鼠被占用或焦点变化会反馈给执行模型。确认已释放自身输入后，模型可在下一轮重新观察并决定如何继续。同轮排队的后续坐标操作会跳过，返回 `skipped_after_input_failure`，仍可请求截图。CyberHand 不会自动重放失败的手势。

使用原生工具时，普通文字回复不能执行动作或确认完成。遗漏调用时会保留已有回执，最多提示模型两次。连续三轮仍未调用工具则返回错误。

Skydive 使用原生结束命令。CyberHand 约定用 `computer.label` 的 `@memory ` 前缀传递一条 JSON 记忆请求，结果通过命令回执和 `computer.inspect` 返回。键盘输入不会触发记忆调用。该约定已通过本地回环测试，接入真实服务时还需确认模型能发送标签并读取回执。

## 模型和观察方式

### 文件分工

默认目录为 `~/.cyberhand/`，可用绝对路径 `CYBERHAND_HOME` 更改配置与任务存储位置。已有安装若将设置和会话保存在旧目录，可将此变量指向原目录。程序不从工作目录查找配置。

| 文件 | 读写范围 |
| --- | --- |
| `config.json` | CLI 与桌面产品共用的 `agent`、`exec`、光标和停止快捷键设置。`use` 只读取 `cursor` 和 `stop` |
| `models.json` | 可选。定义服务商和模型，补充或覆盖内置目录 |
| `auth.json` | 可选。按服务商保存本机密钥，仅在请求模型时读取 |
| `app.json` | Harness 独有的[固定会话](#会话和指令)、[快捷键和外观](#唤醒和外观)、[麦克风与转写](#语音输入和转写)、[语音合成和唤醒](#语音播报和语音唤醒)设置。CLI 和内核不会创建、解析或修改它 |

Harness 共用模型目录、主模型设置和凭据。浏览模型目录时不读取 `auth.json`，派发请求时才解析凭据。`app.json` 只存桌面选项。所有配置支持 JSONC 的 `//`、`/* … */` 注释和尾随逗号，也可使用 `.jsonc` 扩展名，同名的两种文件只能保留一个。

Rust 项目可单独使用 `cyberhand-config` 的 `Config::read` 和 `Config::select` 读取目录、选择模型及推理强度。`cyberhand-model-api` 的 `Client::stream` 接收任务、观察和工具定义，返回文本片段。最终的 `Event::Done` 包含 `ToolBatch` 和整轮用量。`Exchange::new` 将一次响应与按顺序排列的各项结果配对，供后续请求使用。工具执行由宿主负责。只嵌入 `cyberhand-computer-use` 时无需链接网络模型客户端。

### 选择执行模型

`cyberhand models` 离线列出合并后的模型目录和默认选择，隐藏连接地址和凭据。默认不会自动选择服务或发送画面。使用内置模型时可直接设置 `OPENCODE_API_KEY`，再运行下列命令。

```sh
cyberhand models
cyberhand exec --model opencode-go/deepseek-v4.1-flash --vision single --effort low "查看当前文档的标题"
```

要省略命令行选项，在 `config.json` 中设置默认值。

```json
{
  "agent": {
    "model": "opencode-go/deepseek-v4.1-flash",
    "shell": false
  },
  "exec": {
    "model": "opencode-go/deepseek-v4.1-flash",
    "vision": "single"
  },
  "stop": {
    "keys": ["esc", "esc"],
    "interval_ms": 400
  },
  "cursor": {
    "enabled": true,
    "required": false,
    "name": "CyberHand",
    "detail": "name"
  }
}
```

`--model` 使用 `服务商/模型 ID`，优先于 `exec.model`。`--vision` 优先于 `exec.vision`。推理强度依次取 `--effort`、同一模型的 `exec.effort`、模型的 `default_effort`。切换到其他模型时沿用新模型自己的默认值。Skydive 和 Realtime JPEG 暂不接收推理强度设置。

在 `models.json` 中为每个模型列出服务支持的 `efforts`。用 `"default_effort": "high"` 指定其中一级，或用 `"default_effort": null` 交给服务决定。省略该字段时，部分 OpenAI 兼容模型会采用 Codex 模型目录中的默认级别，例如 `gpt-6.3-astra` 用 `low`，`gpt-6-sol` 用 `medium`。只有完整 ID 匹配且该部署声明支持这个级别时才会生效。其他自定义模型省略时由服务决定。用 `cyberhand models` 查看解析后的默认值，`chh effort` 还会显示 Harness 当前生效的级别。

### 自定义模型目录

下面的 `models.json` 修改一个内置模型的默认强度，并增加一组自定义模型。示例使用 OpenAI 兼容协议，`base_url` 中保留服务要求的版本前缀。

```json
{
  "providers": {
    "opencode-go": {
      "models": [
        { "id": "deepseek-v4.1-flash", "default_effort": "high" }
      ]
    },
    "local": {
      "api": "openai-completions",
      "base_url": "http://127.0.0.1:8000/v1",
      "api_key_env": "CYBERHAND_MODEL_KEY",
      "models": [
        {
          "id": "deepseek-v4.1-flash",
          "input": ["text", "image"],
          "output": ["text"],
          "tools": true,
          "efforts": ["low", "high", "max"],
          "default_effort": "low"
        },
        { "id": "judge", "type": "decision", "input": ["text", "image"], "output": ["text"] },
        { "id": "paint", "type": "image", "input": ["text", "image"], "output": ["image"] },
        { "id": "speak", "type": "tts", "api": "openai-tts", "input": ["text"], "output": ["audio"] },
        { "id": "listen", "type": "asr", "api": "openai-asr", "input": ["audio"], "output": ["text"] },
        { "id": "film", "type": "video", "input": ["text", "image"], "output": ["video", "audio"] },
        {
          "id": "omni",
          "type": "omni",
          "api": "openai-completions",
          "input": ["text", "image", "audio", "video"],
          "output": ["text", "image", "audio", "video"]
        }
      ]
    }
  }
}
```

目录以服务商名称和模型 `id` 合并，未覆盖的字段沿用内置值。服务商可以设置默认 `api`，单个模型上的 `api` 优先。协议由这个字段决定，服务商可以任意命名。HTTP 请求会在 `base_url` 后自动追加路径。服务需要任务标识时，可设置 `session_header`，例如 `x-opencode-session`。该自定义 `X-` 请求头只传 CyberHand 任务 UUID。

**升级时请修改旧的语言模型配置。** 将 `api` 值 `chat`、`openai`、`anthropic` 分别改为下表前三项。旧值会报错。`type` 仍可填写 `chat`。

| `api` | 接口 | 追加路径 | 推理强度字段 |
| --- | --- | --- | --- |
| `openai-completions`（默认） | Chat Completions | `/chat/completions` | `reasoning_effort` |
| `openai-responses` | Responses | `/responses` | `reasoning.effort` |
| `anthropic-messages` | Messages | `/v1/messages` | `output_config.effort`，同时启用自适应思考 |
| `qwen-realtime` | [千问实时语音和桌面视频](#千问实时语音和桌面视频) | 使用完整 WSS 地址，追加 `model` 查询参数 | 不支持推理强度和托管搜索 |

**Anthropic Messages 的 `base_url` 填服务根地址，省略 `/v1`。** 例如 `"base_url": "https://api.anthropic.com"`。使用网关时保留其路径前缀，填 `https://gateway.example.com/anthropic` 就会请求 `/anthropic/v1/messages`。多个模型共用一个以 `/v1` 结尾的网关地址时，版本段只会出现一次。

- `input` 和 `output` 独立声明支持的模态，省略时分别默认为 `["text"]`。`type` 为可扩展的模型类别，默认 `chat`。`chat` 和 `omni` 默认启用 `tools`，其他类别需要显式开启。
- 目录可以描述图片、语音和视频生成模型。`exec` 要求文本输入和输出。HTTP 模式还需工具调用，坐标操作需图片输入或在 Skydive 下支持视频输入。Harness 的[转写和播报](#选择转写和播报模型)支持专用服务和具备相应能力的语言模型。图片和视频生成接口尚未实现。
- 可另填显示名 `name`、上下文窗口 `context_window`、输出上限 `max_tokens`，以及每百万 token 的 `cost.input`、`cost.output`、`cost.cache_read`、`cost.cache_write`。未填价格表示未知。
- 密钥优先取 `api_key_env` 指定的环境变量。变量未设置时，可在仅本人可读的 `auth.json` 中按服务商配置，例如 `{"local":{"api_key":"在本机填写"}}`。无需认证的本机服务可同时省略这两项。不要把密钥放进 URL 或提交到仓库。
- 更改内置服务商的地址后，原密钥不会随地址迁移。此时需要认证可重新指定 `api_key_env`。模型单独指定其他地址、`skydive_url` 或 `jpeg_stream_url` 时，也要在该模型中显式指定所用的密钥变量。回环地址以外必须使用 HTTPS 或 WSS。HTTP 不跟随重定向。自动重试的范围见[暂时性故障重试](#暂时性故障重试)。

### 画面传输

支持 Skydive 的部署应在模型中设置 `"supports_skydive": true`、包含 `"video"` 的 `input` 和完整的 `skydive_url`。CLI 无法覆盖这项能力。连接失败会报错，避免将画面自动转发到其他服务。

| `exec --vision` | 画面如何发送 |
| --- | --- |
| `continuous`（默认） | 支持 Skydive 时以 WebRTC 发送 H.264 单向屏幕视频，目标 15 FPS。否则持续采集 JPEG，目标 5 FPS |
| `single` | 每轮自动发送一张新截图。同一轮可以执行多条动作 |
| `on-demand` | 首轮不发图。模型请求截图后只在下一轮附一张图 |

Skydive 会将大帧的 RTP 包分批发送，降低密集画面瞬间填满接收缓冲区的风险。发送完当前帧再采集下一帧，避免积压过期画面。大帧传输或编码较慢时，实际帧率会低于目标值。

同一 Skydive 连接内，重复的命令 ID 复用已有回执。回执按顺序拆成最多 64 KiB 的事件。去重记录达到 65,536 条或按命令 ID 和序列化回执计算达到 8 MiB 时，当前委托返回 `handoff`。开始新的连接前先核对进度。

持续 JPEG 可通过模型配置中的 `jpeg_stream_url` 接入兼容 Realtime 文本输出和 `input_image` 的 WebSocket 服务，模型回复期间仍发送新帧。使用普通 HTTP 时，每轮只发送动作结束后采集的最新 JPEG，跳过未发送的中间帧。三种协议均支持 JSON 和 SSE，只有完整的函数调用才能触发操作，模型的普通文字不会执行。

实时 JPEG 服务需先发送带 `response.id` 的 `response.created`，随后文字增量的 `response_id` 和结束事件的 `response.id` 必须与之匹配。迟到或交错的响应会中止委托。连续 120 秒没有模型进展也会超时，上传画面和连接保活不延长等待时间。

原有 `config.json` 中的 `default` 和内联 `models` 仍可使用。旧版 Chat 的完整 `image_url` 和实时 JPEG 继续接收 JSON 动作行，完整行可以提前执行。不要同时设置 `default` 和 `exec.model`。

## 停止操作

**Wayland** 支持在桌面门户中停止共享。在 Harness 中可点击停止按钮或输入 `/stop`。命令行可按 Ctrl+C 中断当前进程。取消授权和撤销共享产生 `user_stop`，Ctrl+C 直接中断 CLI。Wayland 无法全局监听按键，以下停止快捷键仅适用于 Windows 和 X11。

Windows 和 X11 默认**双击 Esc** 停止当前操作。按下 Esc，松开，再按一次。两次按下间隔最多 400 毫秒。单击、长按自动重复、同时按下多个键或中途按了别的键都不算双击。移动鼠标不会停止任务。

可见的[屏幕批注](#屏幕批注)在绘制命令退出后仍监听停止手势。停止会暂存持久笔迹，只有用户主动恢复时才重新显示。Harness 的 `/force-stop` 也会暂存批注。

只排除 CyberHand 自己发出的按键。远程控制、无障碍键盘和其他软件发送的按键仍可触发停止。Windows 核对注入标志和 CyberHand 的输入标记。X11 坐标任务核对本连接的 XTEST 请求序号，并发的无障碍任务通过 XFixes 检查 CyberHand 的按键标记和输入设备。标记缺失或来源不明确时，按普通输入处理。

同一桌面上同时监听相同快捷键的任务会一起停止。即使新任务在 CyberHand 长按某个键期间启动，它也能响应停止快捷键。用户或其他软件按住的键仍参与组合键判断。

在 `config.json` 顶层用 `stop.keys` 设置按顺序单独按下的键，例如 `["f8", "f9", "f8"]`。支持 1 至 32 个键，名称沿用 `press` 的单键写法。正整数 `stop.interval_ms` 限制每两个相邻按下事件的间隔。超时后，当前按键可以作为新序列的第一键。

普通 `use` 命令在执行键鼠动作、等待或访问无障碍控件期间监听快捷键，包括 `find` 和 `read`。单独的 `list-displays`、`pointer`、`screenshot`、`list-windows` 和 `snapshot` 不开启监听。`use connect` 保留光标期间连续监听，双击可以跨越命令边界，仍须满足时间间隔。`exec` 的整个操作循环都会监听，包括等待模型回复时。前台应用仍会收到按键。

停止时，CyberHand 尝试松开自己按下的键和鼠标按钮，返回 `status: handoff`、`reason: user_stop` 和 `message`。若松键、松开按钮、恢复临时键位、清理光标或写入日志失败，`cleanup_errors` 会附上原因。停止状态仍然有效。收到停止信息后应等待用户明确允许继续，避免自动重放。

最后一个动作可能只完成了一部分。已经交给应用的输入和已发出的网络数据无法撤回。`exec` 会取消排队中的记忆写入，在提交前检测到停止时回滚事务。已进入提交阶段的写入可能完成，写入线程会持有会话锁直到操作结束。

- `use` 直接返回停止信息，不调用模型。
- `agent` 从主模型或任一子代理首次取得桌面控制权起持续监听，包括两次桌面调用之间等待推理的时间。停止会结束整组任务，只请主模型做一次无工具的文字收尾。结果为 `completed=false`，说明放在 `message` 中。最多等待 10 秒，收尾失败仍返回停止信息。仅使用文件或网络的任务可用 Ctrl+C 中断进程。
- Harness 从交互任务开始时监听，覆盖等待模型、后台任务、播报和提问。停止后先释放输入、取消后台任务，主模型最多用 10 秒收尾。期间可以编辑下一条草稿，不会自动提交或恢复旧任务。
- 独立 `exec` 先结束操作和画面发送，释放桌面和光标，再向原执行模型请求文字说明。HTTP 模式发起新的纯文字请求，实时模式只复用可安全发送的连接。若 JPEG 上传被中途打断，直接放弃连接，避免收尾时继续发送旧画面。收尾阶段不执行工具、桌面动作或记忆操作。模型说明单独放在 `report`。最多等待 10 秒，超时或无法取得说明时，`report_error` 分别为 `timeout` 或 `unavailable`。
- 在 Rust 宿主中委托 `exec` 时，给 `Request::run` 传入 `StopRecipient::MainAgent`，停止信息仅返回宿主，由宿主交给主模型。该路径不再向执行模型请求收尾。

## 两种输入方式

**坐标操作**使用当前桌面的鼠标和键盘。每个用户同时只能有一个 CyberHand 坐标操作者。Wayland 不会抓取物理设备，也无法全局检查用户按住的键或按钮。请先松开按键并确认目标窗口，再开始操作。

Windows 和 X11 上，用户移动指针后，下一次定点操作仍会移到指定目标，拖动中移动鼠标可能改变轨迹。需要接手时先用停止快捷键。其他按键或鼠标按钮被按住时，新的输入最多等待 2 秒，超时分别返回 `keyboard_busy` 或 `mouse_button_busy`。等待时焦点或键盘布局改变会返回 `focus_changed`。遇到这些错误时，请等输入释放并核对目标窗口，也可改用支持后台操作的无障碍控件。

```text
list-displays             pointer
screenshot [--region X Y WIDTH HEIGHT] [--output 文件 | 文件 | --base64]
move X Y                  click X Y [BUTTON] [--duration-ms MS]
double X Y [BUTTON]       drag X Y X2 Y2 [BUTTON]
stroke --duration-ms MS [--button BUTTON] X Y X Y ...
scroll DX DY [--at X Y]
press KEY [--duration-ms MS]   text "内容"   wait 毫秒
```

`BUTTON` 可以是 `left`（默认）、`middle` 或 `right`。滚动正数向右或向下。`scroll 0 3 --at 800 400` 先把指针移到指定位置，再向下滚动三步。省略 `--at` 时在当前位置滚动。

要多选、复制拖动或缩放，在 `click`、`double`、`drag`、`stroke` 或 `scroll` 末尾加 `--modifiers`。用 `+` 连接不重复的 `ctrl`、`shift`、`alt` 和 `super`。修饰键仅在这次手势期间按下。`press` 可按住单键或组合键 1～60,000 毫秒，`click` 可原地按住鼠标 4～60,000 毫秒。应用如何响应长按取决于系统和控件。

```sh
cyberhand use click 300 420 --modifiers ctrl
cyberhand use drag 300 420 600 180 --modifiers ctrl+shift
cyberhand use scroll 0 -2 --at 600 180 --modifiers ctrl
cyberhand use press shift+end --duration-ms 120
cyberhand use click 600 180 --duration-ms 800
```

画一笔或拖动经过多个拐点时，用 `stroke`。例如，在画布上沿三角形轮廓拖动一次，回到起点后松开左键。

```sh
cyberhand use stroke --duration-ms 600 100 100 250 100 250 250 100 100
```

给出 2 至 2,048 对坐标，设定时长在相邻点之间均分，每段至少 4 毫秒，整笔最多设置 60 秒。连续重复同一点可在该处停留一段。系统繁忙或等待用户松键时，实际时长可能超过设定值。若绘图应用合并了拐点，可延长每段时间并截图核对。用 `--display` 选屏时，所有点都以该屏左上角为原点。跨屏路径经过显示器间的空隙会在落笔前被拒绝。

一次 `stroke` 从按下鼠标到松开只画一笔。中途停止时，CyberHand 会尝试松开鼠标按钮，当前笔画是否保留由绘图应用决定。例如，Windows 画图收到 Esc 时可能取消整条未完成的笔画。绘制多个独立部分时，分多次调用 `stroke`，每笔完成后再发送下一笔。收到 `user_stop` 后丢弃剩余笔画。

输入文本或长按键盘前，先确认当前焦点。执行中检测到系统键盘焦点或布局变化时会中止，已经输入的内容会保留。文本中的 CRLF、CR 和 LF 均按一次换行处理。拖动时允许跨窗口移动，检测到起始窗口关闭时会松开按钮。

Wayland 的焦点和布局检查取决于合成器提供的协议。通过 GNOME、KDE 等桌面的门户模拟键盘时，`text` 只接受可打印的 ASCII 字符（英文、数字、半角标点和空格）、Tab 和换行。含中文等不支持的字符时，整段文本会在发送按键前被拒绝。请先确认目标编辑器能直接输入英文。CyberHand 不切换输入法，也不借用剪贴板。

支持原生虚拟键盘的合成器使用独立的键盘映射，仍可输入 Unicode 文本。通过无障碍接口调用 `set-value` 时，支持的内容由目标控件决定。

X11 按当前 XKB 键组解析按键。输入文本时，CyberHand 在检查焦点和发送每个字符的按键时短暂独占 X 服务器，其他客户端的请求可能稍有延迟。字符之间会解除独占，应用仍可自行分发已收到的事件。遇到布局中没有的字符，每批临时借用最多 16 个空键码。连续混排时，同一批键码最多覆盖 256 个字符，输入完成或取消时恢复。键盘映射由整个 X11 会话共享，某些应用可能来不及读取短时映射。长文本输入后应读回核对，目标支持时也可用无障碍的 `set-value`。

**无障碍操作**通过 Windows UI Automation 或 Linux AT-SPI 操作控件。不同任务可以并行，且不会转为坐标点击。优先指定 `--window-id` 或 `--app` 限定观察范围。

```powershell
& $ch use --input accessibility list-windows
$tree = & $ch use --input accessibility --window-id $windowId snapshot | ConvertFrom-Json
$tree.data
& $ch use --input accessibility --session $tree.session check $ref
& $ch exec --input accessibility --window-id $windowId "查看复选框是否已勾选"
```

从 `data.windows` 中选择窗口的 `id`，再从快照的 `data.nodes` 中选择控件的完整 `ref_id`。窗口 ID 应按原样传回，重启应用或桌面后重新枚举。未指定选择器时，快照读取前台窗口。控件动作始终回到快照所属窗口，无法确认身份时会报错。快照的 `truncated` 为真时，返回的控件树不完整。

`find` 缩小快照范围，可组合 `--role` 精确匹配角色、`--name` 匹配名称中的文字、`--focused` 限定当前有焦点的控件，至少指定一个条件。匹配忽略大小写。每次成功的 `snapshot` 或 `find` 都替换同一任务的上一批引用，即使匹配结果为空。`read REF` 从应用重新读取单个控件并返回 `data.node`，保留同批引用。快照中的文本值最多返回 1,024 字节，单独读取最多返回 65,536 字节。遇到 `value_truncated` 为真时，返回的值只有开头一段。

```powershell
$scope = @("use", "--input", "accessibility", "--window-id", $windowId)
$result = & $ch @scope find --role textfield --focused | ConvertFrom-Json
if ($result.data.nodes.Count -eq 1 -and $result.data.nodes[0].ref_id) {
    & $ch @scope --session $result.session read $result.data.nodes[0].ref_id
}
```

`focus REF` 将键盘焦点移到前台窗口内可聚焦的控件。它和坐标操作共用输入锁，不会把后台窗口带到前台。检测到按键或鼠标按钮按下时会拒绝切换焦点。Linux 需要能核验输入状态的 X11 会话。`select REF` 通过应用的原生选择接口选择列表项，单选时替换原项，多选时保留已有选项。已选项可重复选择。

其他动作包括 `click`、`set-value`、`toggle`、`check`、`uncheck`、`expand`、`collapse`、`scroll-to` 和 `scroll`。无障碍委托每轮通过所选 HTTP 协议发送新的文字控件树，无需图片，不能指定 `--vision`。任务目录中的 `.refs` 文件只记录最新快照的原生身份和校验信息，不保存控件树、屏幕坐标或输入文本。应用报告为密码的控件会隐藏名称和值。

## Agent 光标

<img src="docs/cursors.png" alt="浅色和深色背景上的黑色坐标光标及蓝、绿、橙三种无障碍光标" width="640">

Wayland 使用系统指针。结果中的 `cursor: false` 表示没有额外绘制 Agent 光标，系统指针仍可见。`--no-cursor` 不会隐藏系统指针。要求强制显示浮层的 `cursor.required: true` 会阻止在 Wayland 上开始任务。

以下光标样式适用于 Windows 和 X11。独立 CLI 使用黑色坐标光标，跟随系统指针，结束时恢复原指针。Harness 默认在坐标操作中绘制[流光主光标](#唤醒和外观)。无障碍光标按任务自动分色，有控件位置时才显示。普通按钮指向中心，复选框和单选按钮优先指向可见的方框或圆点。Windows 原生按钮会按布局识别右侧标记，Linux 按常见的左侧布局估算。使用 `--cursor-color '#BA4871'` 为该任务指定并记住颜色。

在 Harness 和 `cyberhand agent` 中，首次显示坐标光标后，同一次任务里的 `computer_use`、`computer_exec` 和子代理会接续使用它。等待模型回复时，光标跟随你的鼠标，其他坐标操作者仍需等待。任务结束、停止或主动等待你回答问题时，空闲的坐标光标会让出控制权。下次坐标操作会重新显示它。固定会话不会在两次任务之间占用鼠标。

截图会排除当前坐标光标。X11 采集像素时会短暂隐藏浮层，读完立即恢复。没有桌面合成器时，长连接会在 X Composite 扩展可用的情况下为指针下的一个窗口保留被遮挡的画面。缺少该扩展的裸 X11 桌面需要等待应用重绘，立即截图可能看到尚未刷新的区域。

普通无障碍操作结束后，光标会在目标旁短暂停留约 650 毫秒。同一任务的新操作会替换上一个短时标记。`use connect` 会保留有明确位置的目标光标，直到替换、隐藏、停止或断开。单次 CLI 用短时辅助进程完成这段显示，辅助进程自行退出。常驻和嵌入模式直接在进程内绘制。

默认显示光标和名称。用 `--cursor-detail pointer|name|title|summary` 选择仅指针、名称、自动标题或实时动作摘要。标题由本地规则从目标中提取类别。输入文字时摘要只显示字符数。配置 `cursor.required` 为 `true` 时始终启用，并拒绝 `--no-cursor`。

独立 CLI 默认即时定位。在 `config.json` 中设置 `{"cursor":{"smooth":true}}` 开启平滑移动，或给 `use`、`exec`、`agent` 加 `--smooth` 或 `--smooth=false` 覆盖本次设置。例如 `cyberhand use --smooth click 500 300`。常驻模式和 `use connect` 也按每次请求选择。

平滑移动会在点击、指定位置滚动、拖拽和落笔前移动真实鼠标，途中可触发悬停。到位后才按下按键，拖拽与画笔本身的路径和时长不变。微小校正、起点未知、路径跨屏幕空隙或起点在指定屏幕外时直接定位。Wayland 多屏需先选屏才能平滑移动。无障碍操作不受影响。

## 数据边界与测试

`agent` 将本次文字和附件交给主模型。同一请求内的多轮推理可能重复发送附件。普通附件只在日志中保留类型，已提交的[原声历史](#原声历史)写入 JSONL 并可跨请求发送。压缩请求可以包含归档段的原声、本次任务中工具调用和文本结果的有限摘录，排除普通附件正文和临时媒体。交接文字、子任务说明、子任务报告和模型生成的摘要仍可能引用原文。个人指令会发送给主模型及子代理。配置的模型、搜索、抓取和 MCP 服务都可能接收任务数据。请保护好本地会话目录。

Harness 会把主动提交的内容和回答交给主模型。启用 `live_audio` 输入后，主模型还会在手动录音期间收到系统指令、工具定义和麦克风声音。[全双工通话](#全双工语音通话)持续采集并上传麦克风声音，显式开启主屏共享时还包括整个主屏。恢复时可能补传暂存的声音和画面。原声与语音附件可能在当前请求的多轮推理中重复发送。启用转写后，识别服务只收到录音。语音合成服务会收到需朗读的文字。启用[语音唤醒](#语音播报和语音唤醒)后，待命和话轮检测服务也会收到音频。请按数据敏感程度选择服务。

`exec` 会把任务文本、所选观察、记忆目录和工具回执发送到配置的服务。屏幕、控件树和笔记都可能含敏感信息。会话日志和压缩输入使用动作摘要、工具名和执行状态，省略原始工具参数、记忆正文、截图、控件树、模型推理和过程旁白。用户指令、模型交接结果、停止说明和压缩摘要按原文保存，仍可能包含敏感内容。JSONL 和 SQLite 笔记都在本机以明文保存。避免将密钥放入任务描述、命令行或笔记。显式指定的截图文件由调用者管理。

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked
python tests/resident.py target/debug/cyberhand
python tests/desktop.py target/debug/cyberhand
python tests/desktop.py target/debug/cyberhand --daemon
python tests/accessibility.py target/debug/cyberhand
python tests/accessibility.py target/debug/cyberhand --daemon
cargo test --locked -p cyberhand-computer-use disconnect_cancels -- --ignored
cargo test --locked --test transport -- --ignored --nocapture loopback
```

停止快捷键的自动化测试使用 Rust 核心库和实际 CLI。下列命令在独立的 Linux 虚拟桌面运行，覆盖并发任务的按键来源、慢按和双击、键位重映射、按键释放、丢弃预读命令和模型收尾。委托路径验证宿主收到停止信息，执行模型没有收到额外请求。测试会检查 Xvfb 进程，拒绝在普通桌面发送测试按键。

```sh
cargo build --release --locked --bin cyberhand
CYBERHAND_TEST_BINARY="$PWD/target/release/cyberhand" \
  xvfb-run -a -s "-noreset -screen 0 1280x800x24" \
  cargo test --locked --test transport -- --ignored --test-threads=1
```

在 Windows 或 X11 上用实体键盘核对默认快捷键时，选择可安全接收 Esc 的前台应用，运行 `cyberhand use --once wait 8000`。先间隔约一秒按两次，让等待正常结束并返回 `ok`。重新运行同一命令，400 毫秒内按下、松开并再次按下 Esc，应立即返回 `handoff` 和 `user_stop`。

在 Linux 的独立 Xvfb 中验证[屏幕批注](#屏幕批注)，需要 Pillow。下例按像素检查帆船画面和贴图，随后验证 Harness 的流光开关、双会话暂存和键盘恢复。只测 CLI 时可省略 `--harness` 及其路径。

```sh
dbus-run-session -- xvfb-run -a -s "-noreset -screen 0 1280x800x24" \
  python3 -B tests/annotations.py target/release/cyberhand --xvfb --harness target/release/cyberhand-harness
```

在 Linux 上用 `python3 -B tests/wayland.py target/release/cyberhand --samples 50 --idle 5` 验证原生 Wayland。测试主机需要 Sway、GTK 4、PyGObject、Pycairo 和 Pillow。脚本在独立的无头 Sway 会话中禁用 Xwayland，复制单个 CLI 并清空其 `PATH`，核对整屏和局部像素、批注穿透、输入事件、跨窗口焦点变化、常驻服务延迟和空闲开销。独立的 `pointer` 查询需要合成器支持光标位置元数据。

请在空闲的交互式桌面上运行桌面测试。Windows 路径加 `.exe`。`tests/desktop.py` 使用 Tk 和 Pillow，会移动鼠标、发送按键并在画布上画一笔。用 `--output pad.png` 可以只保存画布区域，文件名须未使用。Windows 可加 `--secondary` 在副屏测试全桌面输入、局部截图和模型坐标。

在空闲的 Windows 桌面运行 `python tests/windows_pointer.py target/release/cyberhand.exe --interactive`，可加 `--secondary` 在副屏运行。测试窗口通过 `WM_POINTER` 消息核对闭合笔画的每个拐点、拖动和点击，覆盖单次调用、后台服务和长连接，每种方式都分别开启和关闭 Agent 光标。测试还会在按住鼠标时关闭起始窗口，检查指针是否停止移动并释放按键。

无障碍测试会比较勾选前后的控件像素和光标位置。Windows 使用原生控件，可再加 `--cover` 验证窗口被遮挡时的位置。Linux 需要 GTK 3 和 AT-SPI 会话。在 Xvfb 中运行无障碍测试时，先启动 IceWM 等窗口管理器，供 `list-windows` 枚举测试窗口。传输测试使用内置编码器和本地回环对端，无需在线模型或 API 密钥。连续启动多个 CLI 进程时，建议给 Xvfb 传入 `-noreset`，避免最后一个客户端断开时重置显示服务。

真实模型测试会产生 API 费用。将 `CYBERHAND_TEST_URL` 设为兼容 DeepSeek V4.1 Flash 的服务地址，按[自定义模型目录](#自定义模型目录)中的 `base_url` 规则填写。用 `CYBERHAND_TEST_KEY` 提供测试密钥，然后运行 `python tests/exec_live.py target/release/cyberhand --live`。默认依次测试三种协议，可加 `--api openai-completions`、`--api openai-responses` 或 `--api anthropic-messages` 单独验证。Linux 通过 `xvfb-run` 创建独立桌面，用 Tk 按钮回调核对点击次数并测试恢复会话。Windows 只发送指定测试窗口的控件树，核对复选框和文本框的最终值。

在上述命令后加 `--compact` 可验证长任务恢复。每种协议先在临时配置中通过 `use connect` 执行 420 次 `wait 0`，再让 `exec --session` 用 8,192 token 的本地窗口预算继续任务。测试同时核对实际控件状态、摘要记录、压缩次数及原始操作记录。

`cargo test --locked --test agent` 使用本地协议对端检查附件编码、语音指令的作用范围、模态拒绝、搜索与抓取、工具权限、子代理和压缩恢复。真实模型联调用 `python tests/agent_live.py target/release/cyberhand --live --api openai-completions`，环境变量与 `exec_live.py` 相同，可换用 `openai-responses` 或 `anthropic-messages`。测试要求主模型先委托执行，再亲自核对独立测试窗口的状态。Windows 使用无障碍控件，Linux 在隔离桌面检查点击次数及截图中的随机回执。

[`tests/harness_live.py`](tests/harness_live.py) 使用相同的模型环境变量，会产生 API 费用。它在独立桌面运行 Harness，把合成图片、表格和窗口交给实际模型，要求两个子代理核对库存和 IANA 公开网页。测试通过 IPC 回答问题，核对两个应用的实际状态、交付文件和网页来源。需要 GTK、AT-SPI、Tk、Pillow、DejaVu 字体、IceWM 和可用的图形驱动。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- sh -ec '
  export NO_AT_BRIDGE=0 GTK_MODULES=gail:atk-bridge
  icewm >/dev/null 2>&1 &
  sleep 1
  python3 -B tests/harness_live.py target/release/cyberhand-harness --live --api openai-completions
'
```

用 `cargo test --locked -p cyberhand-harness --lib -- --include-ignored` 验证编辑、会话、设备与协议，以及有图形设备时的离屏渲染。另在隔离桌面检查实际透明度、焦点、全局唤回和音频输入。渲染测试无需发送模型请求。

用 [`tests/harness.py`](tests/harness.py) 验证实际窗口。先分别构建发布版 CLI 和 Harness。脚本使用临时配置，由本地 HTTP 服务模拟模型回复，无需密钥。脚本通过 CLI 输入草稿、收起唤回，连续回答一道选择题和一道自由输入题，随后重启并检查固定会话、`/new`、`/resume` 和 `/pin`。Windows 需要 Python 的 `psutil`，请在没有其他 Harness 实例的空闲测试桌面上运行，期间会切换焦点和发送按键。Linux 使用独立 Xvfb，在输入框下方放置另一个窗口，检查透明区点击穿透、附件移除和撤销，以及拖出发送键松开时的行为。

```powershell
python -B tests/harness.py target/release/cyberhand.exe target/release/cyberhand-harness.exe --interactive
```

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 -B tests/harness.py target/release/cyberhand target/release/cyberhand-harness --xvfb
xvfb-run -a -s "-noreset -screen 0 1600x900x24" \
  cargo test --locked -p cyberhand-harness --test tray -- --ignored
```

要验证 GTK 的隐藏选区窗口、中文选区、空选区和密码框，可在安装了 GTK 3、AT-SPI 与 IceWM 的环境单独运行 [选区测试](tests/harness_selection.py)。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- bash -e -c '
  icewm >/dev/null 2>&1 &
  sleep 1
  python3 -B tests/harness_selection.py target/release/cyberhand target/release/cyberhand-harness --xvfb
'
```

`--samples` 控制重复唤回次数，`--idle` 设置两段空闲观察的秒数。首次启动在 Windows 计时到窗口可见，在 Xvfb 计时到窗口获得焦点。快捷键唤回从长连接发起输入前的检查计时到确认焦点，分别记录后台首次唤回、连续唤回和空闲后唤回。这些时间不包括显示器实际完成刷新的等待。Xvfb 的窗口测试需要 Pillow 来生成大图、核对唤回后的缩略图像素，还需要 `setxkbmap` 在独立显示服务上切换美式、德式、俄式布局，并核对快捷键恢复。

要测量持续监听的 CPU、内存和实际上传量，可用 [待命测试](tests/harness_standby.py)。在普通用户的独立测试环境执行下列命令。私有音频服务只接收测试脚本生成的信号，回环接口分别返回闲聊和有效指令两种判定。测试核对实际送入模型的录音，不衡量语音识别准确率。

```sh
(
  export PULSE_RUNTIME_PATH="$(mktemp -d)"
  export PULSE_SERVER="unix:$PULSE_RUNTIME_PATH/native"
  export PULSE_SOURCE=cyberhand_test_mic
  pulseaudio -n --daemonize=yes --use-pid-file=no --exit-idle-time=30 \
    --load="module-native-protocol-unix socket=$PULSE_RUNTIME_PATH/native" \
    --load="module-pipe-source source_name=$PULSE_SOURCE file=$PULSE_RUNTIME_PATH/mic.pcm format=s16le rate=16000 channels=1" &&
  xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- \
    python3 -B tests/harness_standby.py target/release/cyberhand-harness --seconds 1800
)
```

在 Windows 上可加 `--samples 100` 检查重复唤回时的内存变化。每次唤回后，脚本查询系统判定的点击目标，核对玻璃中心和透明留白，再保留浮窗 125 毫秒让实时背景刷新。这两步都在计时结束后执行。对比第 5 次和最后一次收起时的私有提交量与工作集，可以分辨持续增长与首次使用图形设备的开销。

在安装了 `Microsoft Huihui Desktop` 中文语音的 Windows 上，可将相同的测试环境变量指向提供 `mimo-v2.6-flash` 的 Chat 接口，运行 `python tests/agent_live.py target/release/cyberhand.exe --live --voice`。测试脚本用系统语音离线合成随机编号，通过文件和 JSON Base64 分别发送语音指令，核对模型写入和读回的文件，再恢复会话询问另一段普通录音中的编号。测试会向模型发送合成音频，无需麦克风。

要评估重叠语音，在同时装有 `Microsoft Zira Desktop` 的 Windows 上运行 `python -B tests/agent_speech.py prepare 样本目录`。将新生成的目录交给隔离测试机执行 `xvfb-run -a python3 -B tests/agent_speech.py check 样本目录 target/release/cyberhand --live`。测试使用上述 Chat 环境变量，检查两种声音同时读不同编号的结果、普通附件中的指令、实际工具调用、工作目录和日志。即使编号答对，只要有额外的操作也会报错。测试会产生请求费用。只使用自己生成的样本和可丢弃的环境，关闭 Shell 仍允许模型调用文件和桌面工具。

`tests/workflow.py` 在同一张原生表单上混用控件操作、局部截图和物理键鼠，停止临时服务后再用 `--continue` 读回并修改原字段。Windows 在空闲桌面运行 `python tests/workflow.py target/debug/cyberhand.exe --interactive`。Linux 在上述 GTK 测试的隔离 Xvfb 会话运行 `python3 tests/workflow.py target/debug/cyberhand --xvfb`。

双屏测试需要 Python 的 Pillow 解码 JPEG。Windows 在空闲双屏桌面执行 `python tests/displays.py target/release/cyberhand.exe`，测试会短暂显示色块并移动指针。用 `tests/accessibility.py` 的 `--secondary` 或 `--span` 检查副屏或跨屏窗口中的勾选框与光标。Linux 的双屏测试使用 Tk 把色块从副屏拖到主屏，用按下、移动和释放事件及两屏前后截图确认落点，只在专用的 Xvfb 中执行。

在空闲的 Windows 桌面运行 `python tests/windows_capture.py target/release/cyberhand.exe --interactive`，需要 Pillow 和 psutil。测试会在屏幕上短暂显示黑白色块，不发送输入。它先用系统读点确认颜色已变化，再逐张核验 JPEG，并检查采集进程复用、断开和退出后的内存。主屏至少需要 1024×640。若连接了其他屏幕，还会检查切屏后的截图尺寸、原点和子进程复用，并在至少 256×256 的副屏上核验同尺寸跨屏裁剪和整屏截图的像素。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 tests/displays.py target/release/cyberhand --xvfb
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 tests/gestures.py target/release/cyberhand --xvfb
CYBERHAND_TEST_XVFB=1 xvfb-run -a -s "-noreset -screen 0 1600x900x24" \
  cargo test --locked -p cyberhand-computer-use --lib reject_moved_or_replaced_monitor_without_resize -- --ignored
```

`tests/gestures.py` 在 Tk 画布中绘制三条轨迹，用控件收到的事件和截图像素检查路径，并验证接管、取消、关闭目标和切换显示器时能释放输入。它还会在专用 Xvfb 上测试长文本、切换美式和德式键盘布局，以及恢复临时键码。测试环境需要 `libXtst` 和 `setxkbmap`。可加 `--output drawing.jpg` 保存画布截图，文件名须未使用。

## 性能实测

### 向外部 Agent 返回截图

当宿主支持图片工具结果时，可以在一次对话里复用 `cyberhand mcp --no-cursor`。下表与每次新建 `use --once --no-cursor` 进程对比。使用 `6376eb2` 的 x86-64 基线发布构建、同一桌面任务、空 `PATH`，从请求到 Python 端读出 64×48 JPEG 的尺寸计时 40 次。表中为 P50 / P95，单位毫秒。临时文件一列包含写入和读回。没有计入宿主向模型发送请求的时间。

| 环境 | 常驻 MCP | 单次 Base64 | 单次临时文件 |
| --- | ---: | ---: | ---: |
| Windows 单屏 2560×1600 | 33.32 / 34.96 | 66.76 / 71.40 | 66.84 / 70.86 |
| Debian 13，WSL 2，1600×900 Xvfb 划分双屏 | 0.84 / 0.96 | 3.49 / 4.26 | 3.71 / 4.15 |

首次建连单独测量。Windows 上新复制的程序第一次创建进程耗时 510.03 毫秒，返回第一条协议响应另需 28.95 毫秒，完成初始化、查询工具和显示器再用 0.68 毫秒。同一路径第二次创建进程用时 13.38 毫秒。Linux 上首次三个阶段分别是 0.38、1.40、1.16 毫秒。采集后保持连接 12 秒，两端进程 CPU 时间增量均低于计时器分辨率，结束时工作集和 RSS 分别为 12.71 和 9.12 MiB。两端硬件显示与虚拟显示的等待时间差异很大，小块取图结果不能推算整屏帧率。

复测使用 `python -B tests/screenshot_mcp.py target/release/cyberhand --samples 40 --idle 12`。需要 Pillow，Windows 上给程序路径添加 `.exe` 并安装 psutil。双屏测量仅在无窗口管理器的独立 1600×900 Xvfb 中追加 `--xvfb`。

### 内置 Agent 的本地开销

可用 `python tests/benchmark.py target/release/cyberhand --agent --samples 24 --idle 5` 测量内置 Agent 的本地开销。Windows 路径加 `.exe`，需要 psutil。测试使用临时配置、空 `PATH` 和本地 HTTP 对端，在可用的桌面上关闭光标并调用 `computer_use` 的 `wait 0`。分别报告进程启动到首个请求、首次桌面操作、后续每次工具回复到下一次请求的 P50 和 P95。最后暂缓返回 `handoff`，观察停止监听期间的 CPU 时间和驻留内存。结果不含在线模型推理耗时。

下表使用 `10c5ac3` 的 x86-64 发布构建。启动和首次操作各计时一次，后续往返采样 24 次，耗时单位为毫秒。两个环境等待 5 秒期间，进程 CPU 时间增量均低于计时器分辨率。驻留内存取等待结束时的进程工作集。测试覆盖整个工具往返，包括本地 HTTP、会话记录和停止监听，无法据此推算单次原生输入的耗时。

| 环境 | 启动至首个请求 | 首次桌面操作 | 连续往返 P50 / P95 | 驻留内存 |
| --- | ---: | ---: | ---: | ---: |
| Windows，交互式桌面 | 51.085 | 7.366 | 2.034 / 6.681 | 14.46 MiB |
| Linux，1280×800 Xvfb | 3.019 | 1.955 | 0.704 / 0.744 | 10.38 MiB |

### 直接控制与常驻服务

本节基础测试使用 `04e07ab` 的 x86-64 Release 构建，原生 JPEG 由 Clang 编译，使用 NASM 汇编的 SIMD 代码。两端使用同一台 Core i7-13650HX 机器。Windows 使用 Rust 1.100.0、clang-cl 18.1.8，主屏 2560×1600，副屏 2560×1440，副屏原点为 `[-2560, 160]`。Linux 使用同机 WSL 2 中的 Debian 12、Rust 1.98.1、Clang 14.0.6 和 1280×800 Xvfb。实机与虚拟桌面的分辨率、画面内容不同，请在各平台内比较调用方式。

表中为 **P50 / P95**，单位为毫秒。每组先单独计时首次调用，再采样 24 次。前两种方式每次新建 CLI 进程，Windows 包含 `CREATE_NO_WINDOW` 启动开销。长连接复用 `use connect`。指针查询不创建任务，其余动作使用同一任务。光标默认为名称模式，另测禁用光标和重复显示相同动作摘要。截图包括 JPEG 编码和临时文件写入，裁剪取主屏左上角。`wait 0` 不额外等待。鼠标移动只在隔离桌面交替移动一个像素。

| 平台和动作 | 单次进程 | 常驻服务 + 新进程 | 常驻服务 + 长连接 |
| --- | ---: | ---: | ---: |
| Windows，`wait 0`，禁用光标 | 59.055 / 67.698 | 48.970 / 53.555 | 2.442 / 3.766 |
| Windows，`wait 0`，默认光标 | 74.936 / 86.429 | 48.194 / 50.383 | 1.453 / 2.642 |
| Windows，查询指针 | 43.990 / 46.470 | 44.719 / 49.059 | 0.083 / 0.212 |
| Windows，整屏截图 | 111.096 / 125.834 | 69.461 / 102.600 | 20.378 / 47.184 |
| Windows，320×200 局部截图 | 83.488 / 93.389 | 61.279 / 74.340 | 11.885 / 24.193 |
| Windows，`wait 0`，动作摘要 | 79.309 / 89.890 | 55.184 / 60.433 | 1.655 / 2.455 |
| Linux，`wait 0`，禁用光标 | 2.130 / 4.309 | 1.652 / 2.072 | 0.486 / 0.652 |
| Linux，`wait 0`，默认光标 | 3.073 / 3.966 | 1.927 / 2.279 | 0.620 / 0.855 |
| Linux，查询指针 | 1.593 / 1.981 | 1.299 / 1.534 | 0.190 / 0.230 |
| Linux，整屏截图 | 7.170 / 12.899 | 3.100 / 4.290 | 1.301 / 2.290 |
| Linux，320×200 局部截图 | 3.605 / 4.116 | 2.113 / 2.540 | 0.773 / 1.202 |
| Linux，移动鼠标 | 3.184 / 4.493 | 2.240 / 2.535 | 0.735 / 1.054 |
| Linux，`wait 0`，动作摘要 | 3.070 / 3.381 | 2.246 / 3.347 | 0.604 / 0.745 |

下表前两列分别记录空白配置下单次启动和长连接上的首张整屏截图。长连接此前已执行等待和指针查询。CPU 时间取随后 24 次长连接整屏截图的增量，活动内存取末次响应后的工作集。两者均包含服务及其采集进程，不含客户端和测试程序。各进程的工作集相加时可能重复计算共享页。峰值按末次响应后各进程的计数器分别记录，不能直接相加。

| 平台 | 单次首次 ms | 长连接首次 ms | 24 次 CPU ms | 活动内存 MiB | 服务峰值 MiB | 采集子进程峰值 MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 291.724 | 80.758 | 281.250 | 106.36 | 18.17 | 104.33 |
| Linux | 44.250 | 2.856 | 20.000 | 13.98 | 14.79 | 无 |

压力测试在指针、名称和中文摘要三种光标样式间切换 500 次。保持连接等待 1 秒后观察 10 秒，再断开连接等待 3 秒，继续观察 10 秒。这轮测试中，两个平台在两段观察期内都未测到服务 CPU 时间增长。Windows 上，`input_changed` 记录观察期开始和结束时的系统输入时间戳是否不同。CPU 计数器有精度限制，不能据此推算功耗。

| 平台 | 压测前后句柄或文件描述符 | 保持连接 MiB | 断开后 MiB | 断开后线程 |
| --- | ---: | ---: | ---: | ---: |
| Windows | 201 → 195 | 17.10 | 14.64 | 6 |
| Linux | 18 → 17 | 10.44 | 10.02 | 1 |

高频操作建议复用 `use connect`。确认局部变化时用 `screenshot --region`，以减少读取和编码的像素。Windows 连续大图截图在画面持续变化时会尝试 DXGI。静止画面、驱动初始化和没有新呈现的请求仍可能走 GDI，整屏耗时受桌面活动影响。

在同机 WSL 2 中用 `6c65d0d` 单独复测，移除测试进程继承的构建库搜索路径。首次整屏截图耗时 17.765 毫秒。单次进程整屏 P50 / P95 为 12.232 / 13.320 毫秒，长连接为 3.150 / 4.103 毫秒。长连接截图组的服务 CPU 时间合计 40 毫秒，工作集为 13.24 MiB。两段空闲观察期内均未测到 CPU 时间增长，断开后工作集为 9.30 MiB。

Windows 整屏截图的延迟波动较大。用 `1e8240f` 在相同双屏上独立测两轮，每轮 24 次。长连接 P50 / P95 分别为 41.429 / 47.447 和 17.586 / 46.111 毫秒，进程组 CPU 时间分别为 578.125 和 343.750 毫秒。两轮保持连接的 10 秒内，服务 CPU 时间分别增加 15.625 和 0 毫秒，断开后均为 0。另一次 `04e07ab` 测试期间系统 CPU 占用曾达 100%，长连接整屏为 18.983 / 70.528 毫秒，保持连接时 10 秒内服务 CPU 时间增加了 1,500 毫秒。那一轮未记录输入活动，原因尚未确定。表中选用负载较低的复测，两段观察期内的输入时间戳均未变化。

单独运行 `tests/windows_capture.py`，用三轮共 72 帧黑白交替色块核对画面新鲜度。主屏奇数尺寸裁剪、副屏实际指针下的像素和跨屏相同尺寸裁剪均通过。每轮切屏复用同一采集进程，逐帧采样的进程组工作集最高为 101.76 MiB。停止截图 1 秒后已无采集子进程，最后一轮停止截图后第 1、3、13 秒的主服务工作集均为 13.37 MiB，私有驻留量为 1.34 MiB。

<details>
<summary>Windows 采集进程与读屏方式的早期对照</summary>

在 500 次光标压测和空闲观察后，主服务工作集从 `a828a29` 的 36.51 MiB 降至 `e0129a7` 的 14.71 MiB。另在同一桌面按旧、新、新、旧的顺序交错测试，每个版本冷启动 12 次。服务启动中位耗时从 132.22 降至 95.62 毫秒，单次整屏截图从 166.84 降至 149.96 毫秒，单次 320×200 截图从 126.70 降至 117.09 毫秒。刚启动服务后再通过新 CLI 请求第一张整屏截图，耗时从 156.05 增至 170.59 毫秒。

长连接整屏截图每组跳过首次请求后测 24 次。默认光标下，旧版两组 P50 为 49.38、48.72 毫秒，新版为 47.12、46.88 毫秒。P95 从 58.90、56.05 增至 68.62、61.40 毫秒。两组进程 CPU 时间从 578、672 降至 500、344 毫秒。禁用光标时 P50 从 45.05、49.46 降至 39.89、38.37 毫秒。

在上述默认光标对照中，连续截图结束时进程组工作集由约 61 增至约 91 MiB。停止截图 1.25 秒后，新版采集进程已退出，主服务从旧版约 38 降至约 16.5 MiB。旧版另有约 7.4 MiB 的控制台宿主。两版主服务的私有驻留量均约 2.6 至 3.1 MiB，下降主要来自共享桌面映射。单独运行 `tests/windows_capture.py` 时，三轮逐帧采样的进程组工作集最高为 115.91 MiB。最后一轮停止截图 1、3、13 秒后的主服务工作集均为 14.02 MiB，私有驻留量为 2.29 MiB。

单独测量 Windows 核心库读取 2560×1600 原始画面的耗时，每组 40 帧。GDI 的 P50 / P95 为 47.147 / 57.158 毫秒，调用 `prepare_stream()` 后为 38.005 / 76.637 毫秒。后一组包含异步初始化期间的读取和回退到 GDI 的读取。两组都在帧间编码 JPEG，读屏计时不含编码。GDI 组单独记录的编码 P50 / P95 为 9.414 / 11.232 毫秒。

</details>

#### 重复显示动作摘要

长连接在动作与等待提示之间反复切换。使用 `--cursor-detail summary wait 0` 比较 `1e8240f` 和 `04e07ab`。两个版本都缓存渲染结果，后者复用原生位图。每版交错测 4 组，取各组 P50 和 P95 的中位数，CPU 时间按每次操作折算。

| 平台 | 每组次数 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU µs，旧 → 新 |
| --- | ---: | ---: | ---: | ---: |
| Windows | 200 | 1.921 / 2.919 | 1.435 / 2.421 | 1563 → 1445 |
| Linux | 504 | 0.791 / 1.080 | 0.668 / 0.955 | 401 → 304 |

Windows 使用摘要时，服务的 GDI 对象从 7 个增至 11 个，切回名称后恢复为 7 个。X11 服务器额外保留最多两张位图，切出摘要后释放。同组 Xvfb 的 CPU 时间从每次 291 降至 244 微秒。

#### 在同一目录中恢复不同任务

在 `use connect` 中发送 `--continue --no-cursor wait 0`，核对每次返回的任务 ID。按文件修改时间从新到旧计数，第 32 位需先跳过 31 份其他调用方的日志。Windows 比较 `04e07ab` 与 `931cfd6`，Linux 比较 `afd2fcf` 与 `6c65d0d`。Linux 的测试进程和服务限定在逻辑处理器 0、2、4、6。按旧、新、新、旧和新、旧、旧、新两轮交错运行，每版共 4 组，每组单独记录首次请求，再采样 64 次。下表取各组 P50、P95 和服务 CPU 时间的中位数。

| 平台 | 任务数 | 匹配位置 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU ms，64 次合计，旧 → 新 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Windows | 1 | 1 | 1.476 / 3.201 | 1.514 / 3.083 | 78.1 → 93.8 |
| Windows | 1000 | 1 | 4.549 / 6.391 | 2.988 / 4.522 | 281.3 → 164.1 |
| Windows | 1000 | 32 | 5.918 / 7.206 | 4.606 / 6.555 | 359.4 → 312.5 |
| Windows | 1000 | 240 | 15.269 / 16.653 | 14.290 / 16.456 | 953.1 → 882.8 |
| Linux | 1 | 1 | 0.386 / 0.620 | 0.362 / 0.542 | 10 → 5 |
| Linux | 1000 | 1 | 2.196 / 3.047 | 1.501 / 1.954 | 120 → 80 |
| Linux | 1000 | 32 | 2.172 / 2.538 | 1.544 / 1.937 | 125 → 85 |
| Linux | 1000 | 240 | 2.611 / 3.181 | 2.026 / 2.490 | 145 → 110 |

在 1,000 个任务中命中最新一项时，Windows 和 Linux 的 P50 分别降低 34% 和 32%。单任务时差异在 0.04 毫秒内，Windows 的 P50 略有上升。这台 Linux 主机以 10 毫秒为单位采样 CPU 时间，单任务组的差异小于一个计时单位。

为单独测量分页枚举的影响，另用 `0abe719` 作基准。该版本已省去为无关文件拼接完整路径的开销。1,000 个任务中命中最新一项时，Windows 的 P50 / P95 从 3.864 / 5.757 变为 3.129 / 6.419 毫秒，Linux 从 3.765 / 4.419 变为 3.231 / 3.993 毫秒。两轮测试的系统负载不同。Windows 这轮的 P95 有所上升，第一组结束后为避开桌面输入，暂停过一次。

完成第 240 位查找后，Windows 服务工作集峰值的中位数从 13.10 降至 12.89 MiB，Linux 从 8.60 增至 9.12 MiB。另在 Linux 按相同顺序每组测 12 次，读取 `/proc/<pid>/smaps`。第 240 位查找结束后，堆驻留量中位数从 348 降至 282 KiB，可执行文件映射的驻留量从 6,122 增至 6,888 KiB。

每次查找仍会枚举目录并检查日志的当前修改时间，其他进程追加的任务可立即参与匹配。已知任务 ID 时可用 `--session` 跳过目录查找。

### Wayland 直接控制

使用 `tests/wayland.py` 在 Core i7-14650HX、Arch Linux、Sway 1.12 无头输出上测试 x86-64 Release 构建。分辨率 1280×800，缩放 1，使用 Pixman 和 GTK 4.24.2，关闭 Xwayland。只复制一个 CLI 并清空 `PATH`。每个动作先计时一次，再采样 50 次，单位为毫秒。`--once` 每次启动新进程，系统文件缓存已预热。长连接复用同一个 `use connect` 进程，首条命令不计服务启动时间。

| 动作 | 单次进程首次 | 单次进程 P50 / P95 | 长连接首次 | 长连接 P50 / P95 |
| --- | ---: | ---: | ---: | ---: |
| 枚举显示器 | 1.520 | 1.432 / 1.617 | 1.574 | 0.065 / 0.322 |
| 移动一个像素 | 18.961 | 19.143 / 19.885 | 17.680 | 17.782 / 18.443 |
| 整屏 JPEG，含 Base64 返回 | 6.474 | 16.025 / 16.655 | 4.968 | 16.031 / 16.189 |

测试座席没有物理设备，每次移入首个虚拟指针时需留出时间让应用绑定设备。另在已连接虚拟指针的 Sway 会话中复测 50 次，移动的单次进程 P50 / P95 为 1.858 / 1.958 毫秒，长连接为 0.290 / 0.355 毫秒。两组均不含桌面门户授权。

表中 50 次长连接截图消耗服务进程 CPU 时间 200 毫秒，结束时 RSS 为 8.30 MiB，峰值 12.52 MiB。保持连接和断开连接后分别空闲 5 秒，进程 CPU 时间增量均低于计时器分辨率。这些资源数据不含命令行客户端、合成器和测试窗口。

### X11 输入

#### 文本和滚轮

在独立的 1600×900 Xvfb 中，用同一 Tk 文本框比较三个版本的 Release CLI。A 为 `8fb8a65`，B 为 `afd2fcf`，C 为 `6c65d0d`。测试进程和服务限定在逻辑处理器 0、2、4、6。按 ABC、CBA、CAB、BAC 顺序交错运行，每版 4 组。每次复用长连接和同一任务，关闭光标。每个场景先执行一次，再采样 24 次。下表比较 A 和 C，分别取各组 P50、P95 和服务 CPU 时间的中位数。

计时从发出命令到收到回复，窗口同时处理事件。每次回复后，读取实际文本或核对滚轮事件的位置、数量和可见区域的变化，并检查按键、鼠标按钮和键盘映射是否恢复。

| 操作 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU ms，24 次合计，旧 → 新 |
| --- | ---: | ---: | ---: |
| 12 字符 | 6.160 / 6.983 | 2.040 / 2.677 | 50 → 20 |
| 512 字符，无 Shift | 155.460 / 196.735 | 57.236 / 63.373 | 1455 → 580 |
| 512 字符，含 Shift | 222.266 / 267.607 | 81.625 / 102.691 | 2120 → 815 |
| 128 个重复汉字 | 99.991 / 108.796 | 42.826 / 46.795 | 420 → 165 |
| 80 个不同汉字 | 360.071 / 376.146 | 153.648 / 156.466 | 680 → 185 |
| 88 字符中文句子 | 371.724 / 388.630 | 182.949 / 186.093 | 600 → 210 |
| 232 字符，中英文混排 | 413.885 / 453.887 | 57.075 / 61.796 | 785 → 295 |
| 滚动 10 格 | 2.355 / 3.696 | 1.923 / 2.703 | 25 → 20 |
| 滚动 100 格 | 17.540 / 21.220 | 11.303 / 13.287 | 145 → 100 |

测完所有场景后，服务工作集峰值的中位数从 8.62 增至 8.72 MiB。混排样本重复输入相同的中英文和数字。遇到大量不同的字符时，键盘映射仍需分批替换，耗时取决于文本和系统键盘布局。

混排的组间波动较大。B 和 C 的 4 组 P50 分别为 55.041 至 86.766 和 55.754 至 84.285 毫秒。另一次未限定处理器的 A、B 对照中，混排 P50 从 414.128 降至 57.712 毫秒，滚动 100 格从 18.328 降至 11.995 毫秒。

逐字保护焦点会延迟其他 X11 客户端的请求。用 `8fb8a65` 和 `04e07ab` 在同一个 Xvfb 中每组连续输入 12 次 1,120 字符的混合文本，另一进程每次查询焦点后等待 350 微秒。取 4 组查询 P95 的中位数，旧版为 173 微秒，新版为 474 微秒。此项测量使用本地连接。

#### 连续绘画

在独立的 1600×900 Xvfb 上用 `7d3c175` 的测试脚本，比较 `0f96d99` 和 `0abe719` 的 CLI。测试通过长连接在 Tk 画布上绘制 60 段折线，等待回复时保持 Tk 事件循环运行。每段设定 8 毫秒，每笔核对按下、60 次移动、松开及所有拐点的顺序。使用默认光标，测试进程和服务限定在逻辑处理器 0、2、4、6。两版均保留每个采样点的屏幕和按键检查，新版把这些查询与需要的起始窗口检查一并发送，全部通过后才移动。等待用户松键后还会重新检查起始窗口。

按旧、新、新、旧和新、旧、旧、新交错运行，每版 4 组，每组 16 笔。用画布收到的按下和松开时间戳计算笔画时长，CPU 时间按整组增量折算，包含首次显示光标的开销。取各组中位数。Xvfb 同时承担画布的绘制工作。

| 版本 | 笔画 P50 / P95 ms | 服务 CPU ms/笔 | Xvfb CPU ms/笔 | 服务峰值 MiB |
| --- | ---: | ---: | ---: | ---: |
| `0f96d99` | 481.5 / 482 | 14.06 | 17.50 | 9.14 |
| `0abe719` | 481 / 482 | 12.81 | 17.50 | 9.22 |

另在第 8 次移动后让 X 服务器暂停 72 毫秒，或让另一个客户端按住 F12 约 72 毫秒。每个版本在每个场景下各画 20 笔，都按顺序收到全部拐点，P95 为 482 毫秒。X11 在确认一次移动后至少等 2 毫秒再发送下一次，减少延迟后集中发送造成的事件合并。

把每段缩短到 4 毫秒并关闭光标，同时用 XInput 2.1 记录原始移动。保持 Tk 事件循环运行时，两版各 48 笔，系统和画布每笔都收到了 60 次移动。

绘图应用来不及处理事件时，轨迹可能丢失拐点。此前让 Tk 在处理事件后休眠 1 毫秒，旧版 120 笔中未观察到漏点，新版有 2 笔共漏 3 个点。另将休眠延长到 3.5 毫秒，系统每笔仍收到 60 次移动，Tk 则在旧版 20 笔中的 11 笔、新版 20 笔中的 10 笔合并了移动。

### JPEG 分段编码

运行 `1e8240f` 的 `measure_jpeg_bands`，在同一个 Release 测试程序中交错测量单线程整图编码和截图使用的分段编码。两条路径都复用编码器并返回独立的 JPEG，质量 85，色度采样 4:2:0。每个场景预热 4 帧后采样 40 帧，P50 和 P95 分别取从快到慢的第 20、38 个样本。表中为两轮的中位数，单位为毫秒。Windows 将测试进程限制在逻辑处理器 0、2、4、6、8、10，Linux 不绑定处理器。仅计合成 BGRA 图的编码，不含生成画面、读屏、IPC 或写盘。

| 图像和变化 | Windows 单线程 | Windows 分段 | Linux 单线程 | Linux 分段 | 参考数据 MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1280×800 混合图，整帧变化 | 2.478 / 2.872 | 1.121 / 1.525 | 2.565 / 2.992 | 1.261 / 1.753 | 0.00 |
| 1280×800 混合图，静止 | 2.284 / 2.808 | 0.284 / 0.540 | 2.378 / 2.652 | 0.289 / 0.398 | 1.26 |
| 2560×1600 混合图，整帧变化 | 11.305 / 12.911 | 3.926 / 5.654 | 10.202 / 11.657 | 3.603 / 4.422 | 0.00 |
| 2560×1600 混合图，静止 | 9.583 / 10.899 | 1.649 / 2.049 | 9.714 / 11.819 | 1.411 / 1.792 | 4.87 |
| 3840×2160 混合图，整帧变化 | 20.022 / 22.238 | 6.701 / 8.507 | 21.946 / 25.267 | 7.730 / 9.856 | 0.00 |
| 3840×2160 混合图，静止 | 19.403 / 21.934 | 3.609 / 4.470 | 20.353 / 24.217 | 3.244 / 4.400 | 9.67 |
| 3840×2160 文档，静止 | 16.369 / 17.791 | 2.894 / 3.780 | 16.832 / 18.331 | 2.658 / 3.457 | 3.44 |
| 3840×2160 文档，32 行变化 | 16.530 / 19.473 | 3.463 / 4.443 | 16.724 / 18.055 | 3.054 / 3.836 | 3.02 |
| 3840×2160 渐变侧栏，静止 | 16.617 / 17.720 | 3.468 / 4.134 | 17.478 / 19.489 | 3.168 / 4.423 | 9.53 |

末列是最后一帧后保留的参考像素和索引，不含原始画面、编码器和输出。连续三次编码长度相同时才尝试保存该段参考。第三帧可能因此变慢。下一帧仍要重新读屏并逐字节核对，只有完全相同的分段才能复用。每个采集器最多保留 16 MiB 参考数据，采集线程空闲 500 毫秒后释放。两种编码的 JPEG 字节可能不同。单元测试对照解码后的像素，覆盖尺寸不是 16 的倍数和重启标记回绕的情况。

### JPEG 的 SIMD 和编译器对照

另用 1280×800 混合图单测 JPEG 编码。每组 40 帧，每种配置交错运行 4 组，取各组 P50 的中位数。用同一可执行文件设置 `JSIMD_FORCENONE=1` 关闭 libjpeg-turbo 内置 SIMD 后，Windows 和 Linux 分别为 9.645 和 13.630 毫秒。启用内置 SIMD 后分别为 2.824 和 3.148 毫秒。三个尺寸、两种图案的 JPEG 逐字节一致。[核心库文档](crates/computer-use/README.md)提供编码、采集和进程内截图的独立测试命令。

在 Windows x64 的 Core i7-13650HX 上，用 Rust 1.100.0 发布配置交错测试原生 JPEG 编译器。下表取 `compare_jpeg_codecs` 中 1280×800 混合图每组 40 帧的 P50、P95，再分别取各组中位数。均开启 SIMD，质量 85，色度采样 4:2:0，输出均为 453175 字节，RGB 平均绝对误差均为 6.6186。

| 原生编译器 | 组数 | P50（毫秒） | P95（毫秒） |
| --- | ---: | ---: | ---: |
| clang-cl 18.1.8（`/O2`） | 4 | 2.930 | 3.2635 |
| MSVC 19.51.36248.0（`/O2`） | 4 | 2.968 | 3.2665 |
| MinGW-w64 GCC 14.1.0（`-O3`） | 5 | 3.528 | 3.9790 |

这组测试里 Clang 的 P50 最低，比 MSVC 低约 1.3%，两者 P95 接近。GCC 组同时换用了 Windows GNU 目标。Clang 组为避开旧的 CMake 缓存，将 `turbojpeg-sys` 的 Cargo 优化级别单独设为 2，原生 C 代码使用表中的 `/O2`。

用全新目录和仓库默认发布配置重新构建 Clang 版本，固定到同一个逻辑处理器与 MSVC 交错复测各 6 组，混合图 P50 分别为 3.0985 和 3.119 毫秒。不同画面的排序会变，色块图 P50 分别为 1.500 和 1.4985 毫秒。

单独比较 Windows 上的 Clang 优化级别时，保持相同的 Rust 发布配置和 NASM 2.16.03，固定到同一逻辑处理器，交错运行各 8 组。混合图使用 `/O2` 的 P50 / P95 为 2.9405 / 3.320 毫秒，追加 `/clang:-O3` 后为 2.985 / 3.338 毫秒。Windows 发布构建使用 `/O2`。

在同机 WSL 2 的 Debian 12 中，使用 Rust 1.98.1 和相同的 Linux GNU 目标，Clang 14.0.6 和 GCC 12.2.0 均使用 `-O3` 和 SIMD。混合图交错运行各 6 组，不绑定处理器，Clang 的 P50 / P95 为 2.666 / 3.0095 毫秒，GCC 为 2.7525 / 3.0675 毫秒。两者输出大小和 RGB 误差与上表一致。以上比较只计 JPEG 编码，不能据此推算整次截图或其他机器的加速幅度。

在上述环境中用 Clang 编译原生代码。Windows（`931cfd6`）和 Linux（`6c65d0d`）的单文件 CLI 分别为 19.14 和 16.63 MiB，包含桌面核心、模型传输、TLS、WebRTC、视频编解码和 SQLite。使用宿主默认发布配置编译的独立截图示例分别为 2.85 和 4.60 MiB。示例只链接所用功能，其他宿主的开销取决于调用范围。

### 复测命令

测单次进程时，请检查测试环境是否继承了构建工具的动态库搜索路径。一次 WSL 2 复测中，`LD_LIBRARY_PATH` 包含 Windows 挂载盘上的目录，连 `/usr/bin/true` 的启动中位数都达到 181.7 毫秒，仅保留 Linux 本地目录时为 1.0 毫秒。两组交错测量各 6 次。可在测试命令前加 `env -u LD_LIBRARY_PATH` 做对照，只对该进程及其子进程生效。

可用以下命令在自己的机器上复测。按[从源码构建](#从源码构建)选择编译器，测试命令中的路径应与实际构建目录一致。Windows 可执行文件名加 `.exe`，资源采样需要 Python 的 `psutil`。仅在隔离桌面上加 `--move`，该参数会实际移动指针。

```sh
cargo build --release --locked
python tests/benchmark.py target/release/cyberhand --samples 24 --stress 500 --idle 10
python tests/benchmark.py target/release/cyberhand --resume --samples 24
python tests/benchmark.py target/release/cyberhand --lookup --samples 64
python tests/benchmark.py target/release/cyberhand --annotations --samples 16 --idle 4
```

`--annotations` 在临时配置下显示小箭头，分别统计单次绘制（含 8 毫秒展示）、冷启动服务并绘制、长连接移动和静置资源占用。全程不发送键鼠输入。

`--resume` 单独测量会话恢复。测试生成两份已压缩的临时日志，分别包含 100 和 100,000 条旧操作。每次新建 `exec` 进程，计时到本机回环端收到首个请求，采样进程截至此时的峰值工作集。回环端核对初始目标、最新摘要和保留事件各出现一次，随后直接交接。此测试不调用在线模型，不截图，不发送桌面输入。

`--lookup` 单独测量 `use --continue --no-cursor wait 0` 的长连接往返。脚本在临时目录里建立真实任务，再从这份日志生成同目录下其他调用方的任务，不开启模型连接。每次计时前恢复目标文件的修改时间，避免一次追加把后续匹配都变成最新任务。

以下两条 X11 测试命令需要 Tk、Pillow 和 `libXtst`。测试会移动指针、临时修改键盘映射并向控件发送按键、滚轮或绘画事件，只能在独立的 Xvfb 中运行。比较两个版本时，用同一个脚本依次指定各自的 Release 可执行文件。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" taskset -c 0,2,4,6 python3 tests/benchmark.py target/release/cyberhand --xvfb-input --samples 24
xvfb-run -a -s "-noreset -screen 0 1600x900x24" taskset -c 0,2,4,6 python3 tests/gestures.py target/release/cyberhand --xvfb --stroke-samples 16
```

`--stroke-samples` 单独测带光标的 60 段折线，检查画布实际收到的每个顶点和最终按键状态。`taskset` 约束测试进程和服务。按本机可用逻辑处理器调整编号，或删去 `taskset -c 0,2,4,6`。

## 持续集成与发布

推送到 `main` 或提交拉取请求时，CI 会检查格式，在 Windows 和 Ubuntu 上运行 Clippy 和工作区测试，检查可执行文件的动态依赖，并在空 `PATH` 下单独启动 CLI。两端还会在工作区外构建[核心库文档](crates/computer-use/README.md)中的 Rust 示例，核对依赖和动态链接。Linux 会在隔离桌面中运行该示例，检查同一任务连续两次截图只在内存中传递。CI 还会用项目声明的最低 Rust 版本检查 Linux 编译，并在 Xvfb 中验证单次操作、常驻服务、用户接管、GTK 无障碍、双屏坐标、视频解码和关闭共享内存后的采集。模型回环在本地运行，无需密钥。真实 Windows 桌面和 UI Automation 需按上面的测试说明单独验证。

推送版本标签会自动触发 [Release 工作流](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/release.yml)。工作流对标签指向的提交运行完整 CI，并从七个 crate 的源码包构建项目。Windows 和 Linux 上的安装测试覆盖 Cargo、npm 和安装脚本，分别验证只装 CLI、只装 Harness 和同时安装两者。检查通过后，工作流先向两个注册表发布，再创建 GitHub Release。

两个注册表都需要**逐包**配置可信发布，包括各自的 `cyberhand` 合装包。发布者使用 GitHub Actions 仓库 `MoYeRanqianzhi/CyberHand`、工作流文件名 `release.yml` 和环境 `release`。该环境只允许 `v*` 标签。CI 通过 OIDC 换取临时权限，无需保存注册表令牌。

crates.io 按依赖顺序发布七个源码包。四个库为 `cyberhand-config`、`cyberhand-computer-use`、`cyberhand-model-api` 和 `cyberhand-agent-core`。两个独立包为 `cyberhand-cli` 和 `cyberhand-harness`，合装包 `cyberhand` 依赖它们的同一精确版本。

同一版本在 npm 发布 21 个无作用域包。先发布两个检测包 `cyberhand-cpu-win32-x64-msvc`、`cyberhand-cpu-linux-x64-gnu` 和 16 个程序包，再发布两个独立入口和合装入口 `cyberhand`。合装入口复用下表两行的程序包。在基线包名末尾加 `-v2`、`-v3` 或 `-v4` 即为其余三个[指令集档位](#x86-64-指令集)。

| npm 入口包 | Windows x64 基线 | Linux x64 基线（glibc） |
| --- | --- | --- |
| `cyberhand-cli` | `cyberhand-cli-win32-x64-msvc` | `cyberhand-cli-linux-x64-gnu` |
| `cyberhand-harness` | `cyberhand-harness-win32-x64` | `cyberhand-harness-linux-x64-gnu` |

工作流使用显式编译目标，将构建脚本和过程宏保留在宿主指令集。每个档位都检查可执行文件架构、动态依赖和 JPEG 编译选项。构建机只运行受支持的档位，日志会注明哪些更高档位只做了静态检查。安装测试验证自动选档、手动指定和拒绝不兼容档位。

新增包在首次自动发布前需完成注册和绑定。为每个 npm 包勾选允许 `npm publish`，按 [npm 可信发布说明](https://docs.npmjs.com/trusted-publishers/#trusted-publisher-configuration-expiry) 在配置创建后两天内通过该配置成功发布一次。

发布时，同步更新根目录 `Cargo.toml` 中的 `workspace.package.version` 和 `workspace.dependencies` 中的精确版本，以及 README 和[安装指南](.agents/skills/cyberhand-install/SKILL.md)中的版本号。运行 `cargo check --workspace` 和 `cargo check --manifest-path crates/computer-use-ffi/Cargo.toml` 更新两份锁文件。npm 包版本从工作区版本号生成。提交改动后，直接推送 `main` 和对应的附注标签。下面以 `0.1.0` 为例。

```sh
git push origin main
git tag -a v0.1.0 -m "CyberHand v0.1.0"
git push origin refs/tags/v0.1.0
```

标签格式为 `vMAJOR.MINOR.PATCH`，可加 `-alpha.N`、`-beta.N` 或 `-rc.N`。例如 `v0.2.0-rc.1` 对应版本 `0.2.0-rc.1`。工作流按依赖顺序发布 crate，并将 npm 包发布到 `latest`（稳定版）或 `next`（预发布）。部分发布后重试时，只有校验值与本次构建一致的已发布包才会被跳过。

Release 会从当前提交可追溯的上一个已发布版本开始汇总改动，包含直接推送和合并分支里的提交。`feat`、`fix` 和 `perf` 分别归入新增功能、问题修复和性能改进。工作流跳过版本号提交，并用本版校验清单核对下载链接。需要突出用户可见的变化或升级事项时，在 `git tag -a` 的标题后再加一个 `-m` 写入 Markdown 正文。正文显示在最前面，自动生成的提交明细可展开查看。

两个注册表都成功后，GitHub Release 会提供 23 个独立文件。Windows 和 Linux 各有四档 CLI、四档 Harness、一个 CPU 检测器和一份安装脚本，另附 `CyberHand.ico`、`LICENSE.txt` 和 `SHA256SUMS`。各档共用一份可选的 [Windows 快捷方式图标](.agents/skills/cyberhand-install/SKILL.md#windows-shortcut-icon)。全部下载链接见[安装指南](.agents/skills/cyberhand-install/SKILL.md#downloads)。

## 许可

[MIT](LICENSE)

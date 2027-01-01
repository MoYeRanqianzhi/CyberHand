# 安装、构建与 Wayland 指南

> 凡事豫则立，不豫则废。
> ——《中庸》

CyberHand 为 Windows x64、macOS 14 及以上版本（Apple Silicon 与 Intel）和 Linux x86-64（glibc）提供预编译程序，也可以从源码构建。每个程序都能独立运行，无需另装桌面自动化工具、FFmpeg 或其他编解码库。最省事的装法见 [README](../README.md#安装与试用)；本页介绍其余安装方式、源码构建与 Wayland 授权，最后一节是写给维护者的发布流程。

- [直接安装](#直接安装)
- [macOS 权限](#macos-权限)
- [npm 与 Cargo](#npm-与-cargo)
- [给其他 Agent 使用的 Skill](#给其他-agent-使用的-skill)
- [从源码构建](#从源码构建)
- [在 Wayland 上使用](#在-wayland-上使用)
- [持续集成与发布](#持续集成与发布)

## 直接安装

从 [GitHub Releases](https://github.com/MoYeRanqianzhi/CyberHand/releases) 下载对应平台的安装脚本，先看一遍内容再运行。组件可选 `both`、`cli` 或 `harness`，选择单个组件时只下载对应的程序。脚本核对 SHA-256 和版本号后，把程序与短命令放在同一目录；它不会修改 `PATH`，也不会自动安装 Skill。

| 平台 | 默认安装目录 | 自定义目录 | CLI 基线文件 | Harness 基线文件 |
| --- | --- | --- | --- | --- |
| Windows x64 | `%USERPROFILE%\.local\bin` | `-Dir "$HOME\bin"` | `cyberhand-windows-x64.exe` | `cyberhand-harness-windows-x64.exe` |
| macOS Apple Silicon | `~/.local/bin` | `--dir "$HOME/bin"` | `cyberhand-macos-arm64` | `cyberhand-harness-macos-arm64` |
| macOS Intel | `~/.local/bin` | `--dir "$HOME/bin"` | `cyberhand-macos-x64` | `cyberhand-harness-macos-x64` |
| Linux x86-64（glibc） | `~/.local/bin` | `--dir "$HOME/bin"` | `cyberhand-linux-x64` | `cyberhand-harness-linux-x64` |

```sh
curl -fsSL https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.sh -o install.sh
sh install.sh both
```

```powershell
Invoke-WebRequest https://github.com/MoYeRanqianzhi/CyberHand/releases/latest/download/install.ps1 -OutFile install.ps1
.\install.ps1 both -Dir "$HOME\.local\bin"
```

脚本默认安装最新发布的版本；要安装其他版本，用 `--version` 或 `-Version` 指定已发布的标签。升级已有程序时加 `--force` 或 `-Force`，但遇到其他程序的同名短命令，脚本仍会停止。

**macOS 补发**　Apple Silicon 和 Intel 分别构建。发布页的下载表会在每种架构通过检查后显示链接。如果你的架构仍显示“待补发”，可以保留现有安装，或选择已有该架构下载的版本，用 `sh install.sh both --version TAG` 安装。npm 入口包用 `cyberhand@VERSION` 指定版本，版本号省略开头的 `v`。安装器不会自行换用旧版本或另一种架构。

macOS 和 Linux 的短命令是相对符号链接，Windows 使用小型转发文件，PowerShell、cmd 与 Git Bash 都能调用，无需 Python。把安装目录加入 `PATH` 后，运行 `ch --version` 或 `chh --version` 验证。

### x86-64 指令集

macOS 按 Apple Silicon 或 Intel 选择单个原生版本，使用 `install.sh` 时省略 `--cpu`。npm 依据当前 Node.js 的架构选择版本，建议在 Apple Silicon 上使用原生 arm64 Node.js。

Windows 和 Linux 的安装脚本与 npm 入口包会检测处理器指令，以及操作系统保存寄存器状态的能力，自动选择本机支持的最高档位，每个组件只下载这一档的程序。脚本先验证检测器的 SHA-256，在临时目录中运行它，安装完成后只保留所选程序和短命令。

| 档位 | 主要要求（逐档累加） | Linux CLI 文件示例 |
| --- | --- | --- |
| v1 | x86-64 平台基线。Windows x64 另需 SSE3、CX16 与 LAHF/SAHF | `cyberhand-linux-x64` |
| v2 | SSE3、SSSE3、SSE4.1/4.2、POPCNT、CX16、LAHF/SAHF | `cyberhand-linux-x64-v2` |
| v3 | AVX、AVX2、FMA、F16C、BMI1/2、LZCNT、MOVBE、XSAVE、OSXSAVE | `cyberhand-linux-x64-v3` |
| v4 | AVX-512 F、BW、CD、DQ、VL | `cyberhand-linux-x64-v4` |

需要固定档位时，用 `sh install.sh cli --cpu v3` 或 `.\install.ps1 cli -Cpu v3`，超出本机能力会停止安装。Windows 的档位后缀放在 `.exe` 之前，例如 `cyberhand-harness-windows-x64-v3.exe`。要在同一平台的不同机器间复制程序，可以选 `v1` 跳过检测。各档的实际速度取决于处理器与工作负载。

### 离线与手动安装

**离线安装**　把同一版本的校验清单与所选程序放进一个目录，指定版本并加上 `--from 目录` 或 `-From 目录`。Windows 和 Linux 使用 `SHA256SUMS`，要自动选档还需同版本的 `cyberhand-cpu-linux-x64` 或 `cyberhand-cpu-windows-x64.exe`。Apple Silicon 使用 `SHA256SUMS-macos-arm64`，Intel Mac 使用 `SHA256SUMS-macos-x64`。较早版本的 Mac 程序列在 `SHA256SUMS` 中，仍可从该清单安装。

**手动安装**　Windows 用 `Get-FileHash .\cyberhand*-windows-x64*.exe -Algorithm SHA256` 与清单逐项比对；macOS 用 `shasum -a 256 cyberhand*-macos-*` 逐项比对，Linux 用 `sha256sum --check --ignore-missing SHA256SUMS`，确认所选文件都显示 `OK`，再用 `chmod +x` 赋予执行权限。校验后，把程序改名为 `cyberhand` 或 `cyberhand-harness`（Windows 保留 `.exe`），放进 `PATH` 中的同一目录，然后运行 `cyberhand install-aliases` 建立短命令。

Linux 预编译程序在 Ubuntu 22.04 上构建。旧系统若缺少对应版本的 glibc，可以[从源码构建](#从源码构建)。

## macOS 权限

安装后可先运行 `ch use list-displays` 查看显示器。运行 `chh` 启动 Harness 时需要录屏权限，后台启动和单独打开模型配置窗口也一样。未获授权时程序会提示原因并退出，不会留下常驻进程。授权后重新启动，按 **Option+X** 或点击菜单栏图标唤出输入框。

在“系统设置 → 隐私与安全性”里按实际用途授权。查看系统提示中列出的应用，从终端运行时可能显示终端宿主。修改权限后重新打开相应程序，使用常驻服务时也重新启动该服务。

| 需要的操作 | 对应权限 |
| --- | --- |
| 启动 Harness、截图、截取选区、向模型共享画面 | 屏幕录制或录屏与系统录音 |
| 发送键鼠事件、读取或操作控件、从其他应用读取选区 | 辅助功能 |
| 在其他应用有焦点时监听双击 Esc 等停止手势 | 输入监控 |
| 使用 Harness 录音、语音唤醒或实时通话 | 麦克风 |

录屏权限只在启动桌面实例时统一检查。`chh --help`、`chh --version`、查询或控制已运行实例的命令不重复申请。独立 CLI 仍按操作申请权限。未允许监听停止手势时，需要该保护的操作会返回权限提示。Mac 的按键名称、Retina 坐标及停止方式见[桌面控制](desktop-control.md)。

## npm 与 Cargo

两个组件都需要时，安装合装包 `cyberhand` 即可。合装包与独立包 `cyberhand-cli`、`cyberhand-harness` 提供相同的命令，同一目录中任选一种，更新时沿用原来的包名。各包的安装命令见 [README](../README.md#手动安装)。

### npm

```sh
npm i -g --include=optional --allow-scripts=cyberhand cyberhand
```

`--allow-scripts` 允许入口包在安装时通过 npm 获取对应版本的程序并校验 SHA-256。macOS 按运行 Node.js 的架构选择 Apple Silicon 或 Intel 构建。首次安装时，入口包通过系统 curl 从 GitHub 下载该版本、该架构的校验清单，并在包内缓存，方便离线重建。只能访问 npm 时，可直接安装下面的原生包。在 Windows 和 Linux 上，`--include=optional` 保留本机的 CPU 检测包，合装包只检测一次，两个程序使用同一档位。检测器没有公开的命令，程序运行时也不需要 Node.js。命令默认安装最新发布的版本，要固定版本，在入口包名后加 `@` 和版本号。

确认目标机器支持相应档位后，也可以直接安装[对应的程序包](#持续集成与发布)。这种方式不运行安装脚本，也就跳过了 CPU 检测。入口包与程序包提供相同的长短命令，每个组件任选一种即可。

```sh
npm i -g --ignore-scripts cyberhand-cli-linux-x64-gnu-v3
# macOS Apple Silicon
npm i -g --ignore-scripts cyberhand-cli-darwin-arm64
# macOS Intel
npm i -g --ignore-scripts cyberhand-cli-darwin-x64
```

入口包的 `0.0.0-alpha.0` 版本只提供文档，不含程序，用法见[为项目固定版本](#给其他-agent-使用的-skill)。

### Cargo

Cargo 需要[原生构建工具](#从源码构建)。从注册表安装时，Cargo 不会读取本仓库的 `.cargo/config.toml`；为了静态链接运行库，请在专用终端中先设置平台变量，再安装。Cargo 默认不选预发布版，因此下例用 `--version` 写明了版本号。

```sh
# macOS 14+ (Apple Silicon / Intel)
export MACOSX_DEPLOYMENT_TARGET=14.0
cargo install --locked --version 0.1.0-alpha.22 cyberhand
cyberhand install-aliases
```

```sh
# Linux x86-64 GNU
export CXXSTDLIB_x86_64_unknown_linux_gnu=''
export RUSTFLAGS='-C link-arg=-l:libstdc++.a'
cargo install --locked --version 0.1.0-alpha.22 cyberhand
cyberhand install-aliases
```

```powershell
# Windows x64 MSVC
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo install --locked --version 0.1.0-alpha.22 cyberhand
cyberhand install-aliases
```

只在编译这台机器上使用时，可以在上述 `RUSTFLAGS` 末尾追加 ` -C target-cpu=native`，并保留原有的静态链接选项；要跨机器部署，请按目标机器的能力选择预编译档位。

Cargo 只安装正式命令。装好后运行一次 `cyberhand install-aliases`，为同一目录中已安装的组件建立短命令；只装 Harness 时运行 `cyberhand-harness install-aliases`，在 PowerShell 中可以接上 `| Out-Host`，等待图形程序的输出。新增组件后再运行一次即可。卸载 Cargo 包时，短命令不会随之删除，可以单独移除。

## 给其他 Agent 使用的 Skill

这一步可选。CLI 与 Harness 都内置了与程序版本匹配的两份英文使用指南，用下面的命令即可离线安装到 `~/.agents/skills`。只装了 Harness 时，改用 `chh skill install both`。

```sh
ch skill install both
```

CyberHand 自己默认从 `~/.cyberhand/skills/` 加载本地 Skill。要让它也读取 `~/.agents/skills`，请把该目录加入 [`agent.skills`](configuration.md#agent)。

| Skill | 用途 | 单独安装 |
| --- | --- | --- |
| [`cyberhand-cli`](../.agents/skills/cyberhand-cli/SKILL.md) | 操作桌面和浏览器、编写脚本、运行测试、接入 MCP、委托任务与配置模型 | `ch skill install cli` |
| [`cyberhand-harness`](../.agents/skills/cyberhand-harness/SKILL.md) | 控制浮窗、会话、附件、语音和快捷键 | `chh skill install harness` |
| [`cyberhand-install`](../.agents/skills/cyberhand-install/SKILL.md) | 安装或升级程序，检查 `PATH` 和短命令冲突 | 复制单个 `SKILL.md`，见下方 |

这三份公开 Skill 均以 MIT 许可开源。Harness 还会按模型可用的工具列出浏览器、脚本和工作流的内置 Skill，随程序提供，无需安装。`skill install` 只导出 CLI 和 Harness 两份公开使用指南。详见[搜索、MCP 与 Skill](agent-and-exec.md#搜索mcp-与-skill)。

**升级使用指南**　更新程序不会覆盖已安装的 Skill。若提示 `differs from the bundled skill`，旧版本和本地修改都可能是原因。用 `ch skill install both --dir ./new-skills` 导出到新目录，与当前版本比对，备份并保留自定义内容后再更新。旧指南提到的预置模型可能已不在当前程序中，用 `ch models` 查看实际目录。

<details>
<summary>自定义目录、只装使用指南与为项目固定版本</summary>

**自定义安装目录**　`ch skill install both --dir ./my-skills` 把两份使用指南装进指定的父目录，省略 `both` 同样安装两份。重复安装相同的内容时保留原文件。

**只安装使用指南**　还没安装 CyberHand 时，可以用 npm 的 `skills` 工具把 main 分支上最新的指南安装到 `~/.agents/skills`。只需要一份时，在 `--skill` 后只保留对应的名称。

```sh
npx skills add https://github.com/MoYeRanqianzhi/CyberHand/tree/main/.agents/skills --skill cyberhand-cli cyberhand-harness -g -a universal
```

**安装 `cyberhand-install`**　把 [`SKILL.md`](../.agents/skills/cyberhand-install/SKILL.md) 保存为 `~/.agents/skills/cyberhand-install/SKILL.md`，或在仓库根目录执行下面的命令。装好后，可以对 Agent 说“`$cyberhand-install` 只安装 CLI，验证 `cyberhand` 和 `ch`”。

```sh
npx skills add ./.agents/skills --skill cyberhand-install -g -a universal
```

手动复制 `cyberhand-cli` 或 `cyberhand-harness` 时，请保留各自的完整目录和参考资料。

**为项目固定版本**　在项目根目录执行下列命令，把 npm 文档预览包中的 Skill 同步到项目的 `.agents/skills`。这组命令只安装文档和管理工具。

```sh
npm install -D --save-exact --ignore-scripts skills@1.11.0 cyberhand-cli@0.0.0-alpha.0 cyberhand-harness@0.0.0-alpha.0
npx skills sync -a universal -y
```

</details>

## 从源码构建

在仓库根目录构建 CLI、Harness 或合装包需要 Rust 1.99.1 或更高版本。单独嵌入[桌面核心库](../crates/computer-use/README.md)仍支持 Rust 1.95。

准备好目标平台的 C 与 C++ 工具链、CMake 和 Perl。编译 AV1 编码器需要 Perl，Windows 可以把 Git 安装目录中的 `usr/bin` 追加到构建进程的 `PATH`。x86 与 x86-64 还必须安装 NASM 并加入 `PATH`。libjpeg-turbo、OpenH264、libaom、Rust VP9 编码器与 SQLite 都随程序一起编译，运行时不需要这些构建工具。

**macOS**　使用 Xcode 命令行工具及 macOS 14 或更新的 SDK，准备 CMake 和 Perl。Intel 构建需安装新版 NASM。Apple Silicon 直接使用 ARM SIMD。仓库默认部署目标为 macOS 14，在仓库外通过 Cargo 构建时请设置 `MACOSX_DEPLOYMENT_TARGET=14.0`。CLI 和 Harness 分别生成独立的 Mach-O 文件。

**Windows**　使用 Visual Studio 的 C++ 桌面开发工具和配套的 CMake。CI 与发布包保留 `x86_64-pc-windows-msvc` 目标和静态 C 运行库，原生 C 与 C++ 代码用 `clang-cl` 编译，JPEG 使用 Ninja 和 NASM。用 Clang 复现发布构建、改用 MinGW-w64 GCC，以及宿主的链接设置，见[核心库文档](../crates/computer-use/README.md)。本机也可以使用 MSVC 的 `cl.exe`；若 `PATH` 中的 CMake 识别不了当前的 Visual Studio，可以把 `CMAKE` 指向配套的 `cmake.exe`。

**Linux x86-64 GNU**　需要能提供静态 `libstdc++.a` 的 C++ 工具链。CI 与发布包用 Clang 编译原生代码，CLI 内置 X11、Wayland、D-Bus 和 PipeWire 的协议客户端。在 Ubuntu 上，可以安装 `build-essential clang cmake nasm perl`，再用下面的命令复现：

```sh
CC=clang CXX=clang++ cargo build --release --locked --target-dir target/clang-release --bin cyberhand
```

平台后端和链接选项按编译目标选择，Cargo 使用同一套源码包。默认构建在 x86-64 上做视频颜色转换时，会在运行时检测 AVX2，缺少该指令集时改用标量路径。预编译发行版对 Rust 与原生 C、C++ 代码使用同一档 CPU 目标，不依赖构建机的具体型号。

### 构建与安装

在源码根目录运行下面的命令，把两个程序安装到 Cargo 的 bin 目录并创建短命令。只装 CLI 时，把 `crates/bundle` 换成 `.`；只装 Harness 时，换成 `crates/harness`，再运行 `cyberhand-harness install-aliases`。

```sh
cargo install --locked --path crates/bundle --target-dir target
cyberhand install-aliases
```

只构建两个程序时，用 `cargo build --release --locked -p cyberhand`。合装包与独立包的二进制目标同名，构建整个工作区时请用 `cargo build --workspace --exclude cyberhand`，以免输出文件冲突。

**精简的 Wayland 桌面**　如果系统没有 `libwayland-client.so.0`，请用 `cargo build --release --locked -p cyberhand-cli --bin cyberhand` 单独构建 CLI，它会改用内置的 Rust Wayland 客户端。若与 Harness 在同一次 Cargo 调用中构建，Cargo 会合并依赖特性，CLI 访问 Wayland 时也会加载这套系统库。

**发布配置**　仓库的 `release` 配置使用优化级别 3、完整 LTO 和单个代码生成单元，关闭增量编译并剥离符号。完整 LTO 会增加链接时间和构建时的内存占用。配置保留了栈展开，让输入与光标的清理逻辑有机会在 panic 时运行。外部项目嵌入核心库时，发布配置由宿主工作区决定。

### 构建后试用

下面以 PowerShell 为例；在 macOS 和 Linux 上，把可执行文件路径改为 `./target/release/cyberhand`。

```powershell
cargo build --release --locked
$ch = ".\target\release\cyberhand.exe"
& $ch use --help
$shot = & $ch use screenshot | ConvertFrom-Json
$shot | Select-Object session, path, width, height
& $ch use --session $shot.session wait 200
```

`use` 不需要模型配置。坐标以物理像素为单位；如果调用方展示的是缩略图，请先按原图宽高换算坐标，再执行操作。

### 运行环境要求

| 用途 | 额外要求 |
| --- | --- |
| macOS | 已登录的图形桌面，按操作授予[系统权限](#macos-权限) |
| Windows 坐标操作 | 交互式 Windows 桌面，目标程序需允许当前进程输入 |
| Linux X11 | XTEST。停止快捷键使用 XInput 2.1，光标使用 SHAPE 与 XFixes 4 |
| Linux Wayland | GNOME、KDE 的桌面门户与 PipeWire，或 wlroots 合成器提供的原生协议，见[在 Wayland 上使用](#在-wayland-上使用) |
| 无障碍操作 | Windows 使用系统的 UI Automation，macOS 使用系统辅助功能。Linux 需要桌面会话的 AT-SPI 服务与用户会话总线，X11 的快捷键监听还需要 XInput 2.1 与 XFixes。目标应用须暴露对应的控件和操作 |
| Skydive | 进程内采集与 H.264 编码。所选屏幕的长边最多 3840 像素、短边最多 2160 像素。奇数尺寸只在右侧或底部补齐一个像素，坐标仍以原始画面为准 |

桌面采集、输入、无障碍协议与光标都由 CyberHand 直接实现，Linux 版本还把 D-Bus 客户端库编入了可执行文件。`exec` 与 `agent` 需要能访问的模型服务；只用文本、文件和网络工具的 `agent` 任务不需要图形桌面。

## 在 Wayland 上使用

请在目标图形会话的终端中运行。先查看屏幕，再在屏幕内选一个可见的点试着移动鼠标。下例中的 `eDP-1` 请换成第一条命令返回的实际 ID；第二条命令只移动指针，第三条把当前画面保存为本地 JPEG。

```sh
cyberhand use --once list-displays
cyberhand use --once --display eDP-1 move 320 240
cyberhand use --once --display eDP-1 screenshot
```

**GNOME 与 KDE**　通过系统的 [RemoteDesktop](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html) 和 [ScreenCast](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html) 门户请求授权，请在弹窗中选择指定的整块屏幕。枚举显示器无需授权；单独截图只请求共享屏幕，查询指针也可能需要共享；输入需要键盘、鼠标和屏幕授权，键盘事件交给当前焦点。

**Sway、Cage 等 wlroots 会话**　按合成器实际公开的协议选择后端。读屏使用 `ext-image-copy-capture-v1` 与输出图像源，或 `wlr-screencopy-unstable-v1`；输入需要虚拟指针和虚拟键盘协议。合成器已允许直接访问时，可能不会弹窗。缺少相关协议时会尝试桌面门户，但只有录屏门户的桌面无法借此获得键鼠权限。

**鼠标与接管**　操作使用现有的系统指针，用户仍能移动鼠标和打字，请勿同时操作同一个窗口。合成器能提供位置时，CyberHand 会报告[鼠标位置变化](desktop-control.md#鼠标位置变化)，检测到轨迹冲突时让出当前动作。移动鼠标不会停止任务。Wayland 下没有全局的双击 Esc 监听，可以在终端按 Ctrl+C、点击桌面上的“停止共享”，或在 Harness 中输入 `/stop` 来中止。

**连续使用**　[Harness](harness.md#wayland-上的授权) 在启动时统一申请桌面权限，独立的命令行进程不继承这份授权。`--once` 结束即释放授权，每次运行都可能再次弹窗。需要执行多条命令时，请使用[常驻服务与长连接](desktop-control.md#高频长连接)：同一条 `use connect` 连接可以复用授权，首次从只读升级到输入时会再请求一次；断开连接或结束命令行 Agent 任务后即释放授权。

`use screenshot` 只取一帧。[Skydive](agent-and-exec.md#观察方式与画面传输) 在同一授权会话内持续取帧，直接编码为 H.264 并通过 WebRTC 发送。GNOME 与 KDE 使用门户返回的 PipeWire 连接，目前支持 ClientNode 版本 6、激活区版本 1 和共享内存中的 32 位 RGB 图像；只提供 DMA-BUF 或无法唯一定位目标屏幕时会报错。

## 持续集成与发布

本节写给维护者。

### 持续集成

推送到 `main` 或提交拉取请求时，CI 会检查格式，在 macOS、Windows 与 Ubuntu 上运行 Clippy 和工作区测试，检查可执行文件的动态依赖，并在空 `PATH` 下单独启动 CLI。macOS 还会核对 C 库的导出符号和安装名称。Windows 和 Ubuntu 会在工作区外构建[核心库文档](../crates/computer-use/README.md)中的 Rust 示例，核对依赖与动态链接；Linux 会在隔离桌面中运行这个示例，检查同一任务的连续两次截图只在内存中传递。

CI 还用项目声明的最低 Rust 版本检查 Linux 编译，并在 Xvfb 中验证单次操作、常驻服务、用户接管、GTK 无障碍、双屏坐标、视频解码，以及关闭共享内存后的采集。模型回环在本地运行，无需密钥。真实的 Windows 桌面与 UI Automation 需要按[测试指南](benchmarks.md#自动化与实机测试)单独验证。

### 发布流程

推送版本标签会触发 [Release 工作流](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/release.yml)。主发布检查 Windows、Linux、最低 Rust 版本和七个 crate 的源码包。安装测试覆盖 Cargo、npm 和安装脚本，分别验证只装 CLI、只装 Harness 与同时安装两者。通过后发布 crates.io、npm 和 GitHub Release。

**Mac 构建**　主发布完成后，工作流用原标签分别启动 Apple Silicon 和 Intel 两次独立运行。两者各自运行对应平台的 CI、原生构建和安装测试，使用主发布已上架的三个 npm 入口包。每种架构通过后，先向原 Release 追加两个程序和独立清单，更新下载表中的对应行，再发布该架构的两个 npm 原生包。排队、超时和失败只影响对应架构。主发布和另一架构均无需等待。

**可信发布**　两个注册表都需要**逐包**配置可信发布，包括各自的 `cyberhand` 合装包。发布者填写 GitHub Actions 仓库 `MoYeRanqianzhi/CyberHand`、工作流文件名 `release.yml` 和环境 `release`，该环境只允许 `v*` 标签。CI 通过 OIDC 换取临时权限，无需保存注册表令牌。新增包在首次自动发布前需要完成注册和绑定：为每个 npm 包勾选允许 `npm publish`，并按 [npm 可信发布说明](https://docs.npmjs.com/trusted-publishers/#trusted-publisher-configuration-expiry)，在配置创建后两天内通过该配置成功发布一次。

**crates.io**　按依赖顺序发布七个源码包：四个库 `cyberhand-config`、`cyberhand-computer-use`、`cyberhand-model-api` 与 `cyberhand-agent-core`，两个独立包 `cyberhand-cli` 与 `cyberhand-harness`，以及依赖它们同一精确版本的合装包 `cyberhand`。

**npm**　主发布包含 21 个包。先发布两个检测包 `cyberhand-cpu-win32-x64-msvc`、`cyberhand-cpu-linux-x64-gnu` 和 16 个程序包，再发布两个独立入口和合装入口 `cyberhand`。补齐 Mac 后共 25 个包，版本号相同。合装入口复用下表两行的程序包。在 Windows 或 Linux 基线包名末尾加上 `-v2`、`-v3` 或 `-v4`，即为其余三个[指令集档位](#x86-64-指令集)。

| npm 入口包 | Windows x64 基线 | Linux x64 基线（glibc） | macOS Apple Silicon | macOS Intel |
| --- | --- | --- | --- | --- |
| `cyberhand-cli` | `cyberhand-cli-win32-x64-msvc` | `cyberhand-cli-linux-x64-gnu` | `cyberhand-cli-darwin-arm64` | `cyberhand-cli-darwin-x64` |
| `cyberhand-harness` | `cyberhand-harness-win32-x64` | `cyberhand-harness-linux-x64-gnu` | `cyberhand-harness-darwin-arm64` | `cyberhand-harness-darwin-x64` |

工作流使用显式编译目标，把构建脚本和过程宏保留在宿主指令集。每个档位都会检查可执行文件架构、动态依赖和 JPEG 编译选项。构建机只运行它支持的档位，日志会注明哪些更高档位只做了静态检查。安装测试验证自动选档、手动指定和拒绝不兼容的档位。

**GitHub Release**　主发布提供 23 个文件。Windows 与 Linux 各有四档 CLI、四档 Harness、一个 CPU 检测器和一份安装脚本，另附 [Windows 快捷方式图标](../.agents/skills/cyberhand-install/SKILL.md#windows-shortcut-icon) `CyberHand.ico`、`LICENSE.txt` 与 `SHA256SUMS`。macOS 与 Linux 共用安装脚本，每种架构追加三个文件，全部补齐后共 29 个文件。主清单始终保持原样，下载链接见[安装 Skill](../.agents/skills/cyberhand-install/SKILL.md#downloads)。

### 发布新版本

1. 同步更新版本号：根目录 `Cargo.toml` 中的 `workspace.package.version` 和 `workspace.dependencies` 中的精确版本，以及 [README](../README.md)、[英文 README](../README.en.md) 和本页 Cargo 示例中的版本号。npm 包的版本由工作区版本号生成；安装脚本、npm 命令和 [`cyberhand-install`](../.agents/skills/cyberhand-install/SKILL.md) 都指向最新发布，无需修改。
2. 运行 `cargo check --workspace` 和 `cargo check --manifest-path crates/computer-use-ffi/Cargo.toml`，更新两份锁文件，然后提交改动。
3. 直接推送 `main` 和对应的附注标签。下面以 `0.1.0` 为例：

```sh
git push origin main
git tag -a v0.1.0 -m "CyberHand v0.1.0"
git push origin refs/tags/v0.1.0
```

标签格式为 `vMAJOR.MINOR.PATCH`，可以加 `-alpha.N`、`-beta.N` 或 `-rc.N`，例如 `v0.2.0-rc.1` 对应版本 `0.2.0-rc.1`。预发布版本同样设为 GitHub 和 npm 的 `latest`。如果较旧的 Mac 版本晚于新版完成，补发时保留该原生包的新版 `latest`。

**重试 Mac 补发**　优先在对应运行中选择“重新运行失败的作业”，以复用已验证的构建产物。若派发失败，用 `gh workflow run release.yml --ref TAG -f macos=arm64` 或 `gh workflow run release.yml --ref TAG -f macos=x64` 单独启动。将 `TAG` 换成原发布标签。已有附件或 npm 包的校验值必须一致，补发不会覆盖不同内容、重新发布其他平台或移动标签。

**发布说明**　Release 从当前提交可追溯的上一个已发布版本开始汇总改动，包括直接推送和合并分支里的提交。`feat`、`fix` 与 `perf` 分别归入新增功能、问题修复和性能改进；工作流跳过版本号提交，并用本版校验清单核对下载链接。需要突出用户可见的变化或升级事项时，在 `git tag -a` 的标题之后再加一个 `-m` 写入 Markdown 正文。正文显示在最前面，自动生成的提交明细可以展开查看。

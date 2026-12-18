# CyberHand

[![CI](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/ci.yml)

CyberHand 是 Agent 观察和操作电脑的基础组件。其他项目可以直接嵌入 Rust 核心库 [cyberhand-computer-use](crates/computer-use/README.md)，也可以通过 CLI 在同一任务中切换直接控制和模型委托。

| 命令 | 用途 |
| --- | --- |
| `cyberhand use screenshot` | 直接操作电脑，每次执行一个动作，无需模型 |
| `cyberhand models` | 离线查看模型、输入与输出能力和可选的推理强度 |
| `cyberhand exec "找出当前文档的交付日期"` | 用自然语言描述任务，交给快速执行模型完成 |
| `cyberhand agent "核对未发货数量，写入报告并复核" "@订单.csv"` | 由内置主模型规划、调用工具、分派子任务并验证结果 |

`cyberhand run` 预留给脚本和预先编排的多步操作，当前版本尚未开放。

核心库提供桌面操作、画面采集、光标、标签和会话管理，独立于模型传输层。设计目标是让单次调用快速启动，让常驻服务在连续操作时保持低延迟，空闲时尽量不占用计算资源。下文列出当前版本的实际依赖和实测数据。

需要自行实现 Agent 时，可以单独使用 [cyberhand-agent-core](crates/agent-core/src/lib.rs)。它负责逐轮请求模型、关联工具调用和结果、管理上下文预算。宿主通过 `Runtime` 提供观察、执行工具、检查取消并保存摘要。`Runtime::respond` 接收一轮的全部调用。宿主可以用 `schedule` 指定并发上限和两个操作之间的冲突条件，按模型发出调用的顺序取回结果。[纯文字宿主示例](crates/agent-core/tests/loop.rs) 无需桌面环境。`agent` 和 HTTP 模式下的 `exec` 复用同一套循环，各自定义工具和上下文。

## 实机示例

![湖畔落日，雪山和松林环绕湖面，一艘帆船驶过夕阳的倒影](docs/paint-demo.png)

《湖畔落日》由 Agent 通过 `cyberhand use` 在画图软件里逐笔绘制。Agent 根据截图选取颜色和工具，用点击、拖动和连续笔画完成画面。上图裁自实际画布截图。

## 安装与试用

有已发布版本时，从 [GitHub Releases](https://github.com/MoYeRanqianzhi/CyberHand/releases) 下载对应的 x86-64 压缩包和同一版本的 `SHA256SUMS`。在下载目录校验文件后解压，把可执行文件所在目录加入 `PATH`，用 `cyberhand --version` 检查安装。

| 平台 | 文件名后缀 | 校验方法 |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc.zip` | 用 PowerShell 运行 `Get-FileHash .\cyberhand-*.zip -Algorithm SHA256`，与清单中同名文件的摘要比对 |
| Linux X11 | `x86_64-unknown-linux-gnu.tar.gz` | 运行 `sha256sum --check --ignore-missing SHA256SUMS`，确认下载的文件显示 `OK` |

压缩包包含一个可独立运行的 CLI、说明和许可证。只复制可执行文件即可使用，无需安装桌面自动化工具、FFmpeg 或额外的编解码库。Linux 预编译包在 Ubuntu 22.04 上构建，旧系统若缺少对应的 glibc 版本，可以从源码构建。

### 从源码构建

在仓库根目录使用 Rust 1.95 或更高版本构建。准备好目标平台的 C、C++ 工具链和 CMake。x86 和 x86-64 还必须安装 NASM 并将它加入 `PATH`，用于编译 JPEG 的 SIMD 路径。libjpeg-turbo、OpenH264 和 SQLite 均随 CLI 编译，运行时无需这些构建工具。

- Windows 使用 Visual Studio 的 C++ 桌面开发工具和配套 CMake。CI 和发布包保留 `x86_64-pc-windows-msvc` 目标和静态 C 运行库，原生 C/C++ 代码用 `clang-cl` 编译，JPEG 使用 Ninja 和 NASM。参见[复现 Clang 构建和宿主链接设置](crates/computer-use/README.md)。本机也可使用 MSVC 的 `cl.exe`，若 `PATH` 中的 CMake 无法识别当前 Visual Studio，可将 `CMAKE` 指向配套的 `cmake.exe`。
- Linux x86-64 GNU 构建需要提供静态 `libstdc++.a` 的 C++ 工具链。CI 和发布包用 Clang 编译原生代码。在 Ubuntu 上可安装 `build-essential clang cmake nasm`，再用 `CC=clang CXX=clang++ cargo build --release --locked --target-dir target/clang-release --bin cyberhand` 复现。X11 协议和 D-Bus 客户端随程序编译。

平台后端和链接选项按编译目标选择。x86-64 的视频颜色转换在运行时检测 AVX2，缺少该指令集时使用标量路径。发布构建无需指定 `target-cpu=native`。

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
| Linux 坐标操作 | X11 与 XTEST。停止快捷键使用 XInput 2.1，光标使用 SHAPE 和 XFixes 4。暂不支持原生 Wayland |
| 无障碍操作 | Windows 使用系统 UI Automation。Linux 需要桌面会话的 AT-SPI 服务与用户会话总线，快捷键监听还需要 X11、XInput 2.1 和 XFixes。目标应用须暴露对应控件和操作 |
| Skydive | 进程内采集和 H.264 编码。所选屏幕长边最多 3840 像素、短边最多 2160 像素。奇数尺寸只在右侧或底部补齐一个像素，坐标仍以原始画面为准 |

桌面采集、输入、无障碍协议和光标均由 CyberHand 直接实现。Linux 版本将 D-Bus 客户端库编入可执行文件。`exec` 和 `agent` 需要可访问的模型服务。仅使用文本、文件和网络工具的 `agent` 任务无需图形桌面。

### 预览 CyberHand Harness

在仓库根目录运行 `cargo run --release --locked -p cyberhand-harness` 可打开桌面输入框。这个独立包支持本地输入和麦克风录音。发送和任务执行仍是预览，不连接模型或转写服务。默认构建 CLI 时不会引入浮窗的图形和录音依赖。

输入框、托盘和指令提示跟随系统界面语言。中文环境下有可用的中文字体时显示中文，其他情况下显示英文。

输入框默认在指针所在屏幕的工作区底部居中，玻璃下沿距底边 72 个逻辑像素。文字框为 560 × 64，字号为 16。原声模式收窄到 352 × 64。右侧主按钮直径为 34，可点击区域直径为 44。尺寸随屏幕缩放，窄屏会缩短输入框。拖动左侧玻璃指针可移动浮窗。待机时指针高光缓慢流动，执行时尖端轻点并扩出涟漪，停止后指针静止。失焦时仍播放动画。

按 Esc 依次关闭弹出的选项、取消正在进行的语音输入、收起输入框。收起后保留草稿和撤销记录，停止绘制。按 **Alt+X**、再次运行同一程序或单击托盘图标可唤回。仅在原声模式待说话时，按唤醒键会直接开始录音。右键托盘图标可切换主模型、思考强度或控制任务。Linux 使用 StatusNotifierItem 和 DBusMenu。面板自行绘制菜单时外观随桌面主题。没有托盘的桌面也能用输入框完成相同操作。

在空白输入框键入 `/` 查看指令。用上下键选择、Tab 补全、Enter 确认，也可直接点击。以 `//` 开头或含有附件的草稿按普通输入处理。

| 指令 | 操作 |
| --- | --- |
| `/model`、`/effort` | 打开可选项，也可直接输入 `/model 提供商/模型` 或 `/effort high`。用 `/effort default` 恢复模型默认值 |
| `/settings` | 选择麦克风、切换流光光标、修改或关闭唤醒快捷键 |
| `/mic` | 打开麦克风列表，选择跟随系统默认或指定输入设备 |
| `/show` | 打开展示与提问样例。可在图上试用流光光标、点击涟漪和两种配色 |
| `/status`、`/reload` | 查看当前任务和模型，或重新读取配置。重读时恢复文件中的模型、思考强度和桌面设置 |
| `/new` | 新建并固定一个会话 |
| `/resume`、`/pin` | 从最近会话中选择，或在指令后加完整会话 ID。两者都会切换并固定会话 |
| `/stop`、`/continue` | 停止当前任务，或在同一会话中继续已停止的任务 |
| `/help`、`/hide`、`/quit` | 查看指令、收起输入框、退出程序。有草稿或任务时退出需确认 |

Harness 将固定会话的完整 ID 写入 `app.json` 或 `app.jsonc` 的 `pinned_session`。收起、重新唤醒和重启都会保留它。修改配置后执行 `/reload` 可切换。托盘的“会话”菜单也可新建或恢复。会话列表按最近修改时间显示最多 64 项，只列出主 Agent 的会话。选择更早的会话可用完整 ID。执行中的任务需要先停止才能切换会话。CLI 的 `--continue` 仍按调用方会话或目录查找，不读取这个固定项。

把文件拖到输入框上，边缘会亮起，右侧按钮变为加号。移开即可取消。松手后，每个文件在当前光标处占一个位置，也可以替换选区。例如先输入“把做成明信片”，将光标放在“把”后面，再拖入照片。只加附件时提示语就会消失。长文件名从中间省略，鼠标停在正文里的文件名上半秒可查看完整名称、类型和可用的大小信息。图片还会显示分辨率和保留原比例的预览。

下沿的小图按正文顺序排列。点击小图选中对应附件，悬停后点击 × 可移除。左右键、Shift 选区、退格键和 Delete 都把每个附件当作一个字。Ctrl+Z 可撤销最近的编辑。重复路径只添加一次，超过 64 个文件时须先点击提示或按退格键关闭提示才能模拟发送。

预览在内存中保存草稿。拖动经过时不读取文件，放下后在后台读取可见附件的文件信息。JPEG、PNG、WebP、GIF 和 BMP 图片在本地生成缩略图。单张图片至多 24 MiB、2000 万像素，任一边不超过 8192 像素。无法预览时保留文件图标。不会把附件上传或写入单独的缓存文件。

输入文字或附加文件后按 Enter 或点击箭头可模拟发送。执行中可追加指令作为引导。没有待发送的内容时点击方块可停止，点击三角形可继续。文字框空白时按 Enter 不触发操作。

#### 唤醒和外观

在 `/settings` 或托盘设置中选“修改唤醒键”，按下新组合键，再选择单次或连按两次。用 Enter 或鼠标确认会写入原来的 `app.json` 或 `app.jsonc`，保留注释和其他字段。按 S 临时应用，重启或 `/reload` 恢复文件设置。Esc 取消。若系统拒绝注册，原快捷键继续有效。默认值如下。

```json
{
  "wake": { "keys": ["alt+x"], "interval_ms": 400 },
  "glass_cursor": true
}
```

`wake: null` 关闭全局唤醒。每个数组元素是一次完整的组合键，支持 1 到 32 步。字母、数字和 Space 须搭配 Ctrl、Alt、Super（Win）中的至少一个，也能加入 Shift。F1 至 F24 可以单独使用。系统保留的组合键可能不可用。每一步都会注册为全局快捷键，会占用其他应用中的同名快捷键。

例如 `"keys": ["alt+x", "alt+x"]` 要在松开 X 后再次按下，相邻两次按下最多间隔 `interval_ms` 毫秒，长按不算连按。只匹配已注册的快捷键，不监听其他输入。停止操作的双 Esc 仍由 `config.json` 的 `stop` 独立控制。

#### 展示浮窗预览

输入 `/show` 后，独立的玻璃浮窗会展示山湖插画、文件名、尺寸和问题。点击“暖霞”或“蓝调”可预览配色，也可用上下键或 Tab 切换选项。直接打字或点击最后一行的“输入其他想法”即可填写自定义回答。切换选项会保留已输入的文字。

点击右下角的“提交”或按 Enter 提交当前选中的回答。自定义回答需要输入非空白内容并完成输入法选字后才能提交。

回答只在本地预览，和主输入框的草稿分开。即使输入 `/quit` 也只会作为文字回答。按 Esc 或点击右上角的 × 取消并返回主输入框。

把鼠标移到图上即可预览流光指针。点击后，即使马上移开指针，涟漪仍从原点击位置散开。离开图片恢复系统指针。在 `/settings` 里关闭或设置 `"glass_cursor": false` 可停用效果。预览只影响浮窗内的图片区域，桌面坐标操作、无障碍多光标和 CLI 保持原样。

#### 语音输入预览

用 `/model` 或托盘切换主模型。波形按钮随主模型的输入能力和所用协议变化。Windows 通过 WASAPI 采集，Linux 需要本机 PulseAudio 或 PipeWire-Pulse 服务及 `libpulse.so.0`。

默认在每次开始或继续录音时使用系统当前的输入设备。输入 `/mic`，或在 `/settings` 和托盘菜单中点“选择麦克风”。也可以右键点击语音按钮或声波。打开列表不会启动录音。插拔设备后可点“刷新设备列表”。同名设备用序号区分。

单击设备或用上下键选中后按 Enter，Harness 将系统设备 ID 保存到 `app.json` 或 `app.jsonc` 的顶层字段 `microphone`，保留其他字段和注释。选择“跟随系统默认”会写入 `"microphone": null`，省略该字段效果相同。按 S 只在本次运行生效，重启或 `/reload` 恢复文件中的选择。

原声和转写共用所选麦克风。录音中更换设备会接着录，计时不会归零。暂停时切换要点“继续”才会开麦。指定设备不可用时会提示，不会自动改用其他麦克风。已有的原声会暂停保留，转写中的文字草稿也会保留。

声波高度来自实际音量，静音时收成一排光点。计时按收到的采样计算。每段最多 10 分钟，原声录满后自动暂停，可以发送或重录。录音只在内存中保存，模拟发送、取消、重录、切回文字、切换模型、收起或退出时清除。预览不读取转写密钥，不上传音频。

| 当前设置 | 点击波形后的操作 |
| --- | --- |
| 主模型和协议支持音频输入 | 浮窗收窄，中央显示声波，左侧显示本段时长。可拖入附件，悬停下沿的小图查看详情。点键盘图标回到原来的文字草稿与选区 |
| 无法输入原声，已配置转写 | 文字草稿保持可见、可编辑，声波在右侧。点击勾号或按 Enter 结束录音，提示预览尚未连接转写服务。草稿保留，不自动发送。点击 × 或按 Esc 取消录音 |
| 无法输入原声，未配置转写 | 隐藏波形按钮 |

点中央声波暂停原声输入，计时随即停下。“继续”从暂停处接着录，“重录”从零开始，保留附件和文字草稿。录制中和暂停后都可点右侧主按钮或按 Enter 模拟发送本段原声和附件。按 Esc 取消本段。

发送或取消后，浮窗留在原声模式。点击中央的“点击说话”或按唤醒键开始下一段。正在录音或已经暂停时，重复按唤醒键不会覆盖录音或自动继续。按 Enter、拖入附件、点击托盘或再次启动程序都不会开麦。等待时右侧主按钮仍可停止或继续当前任务。

转写默认关闭。如需试用，在配置目录的 `app.json` 中填写识别接口完整地址和密钥的环境变量名，再用 `/reload` 重读。下面的示例地址只用于演示配置格式。

```json
{
  "transcription": {
    "url": "https://speech.example.com/transcribe",
    "api_key_env": "DEEPSEEK_API_KEY"
  }
}
```

原声输入优先于转写。接入识别服务后，转写文字会留在输入框中，**不会自动发送**。拖入的音频始终作为附件处理。模型不支持音频时，模拟发送会提示不支持并保留草稿，附件不会交给转写服务。

玻璃效果需要支持透明窗口的合成桌面。输入框中心会把下方画面轻微放大约 2.6%，靠近圆边时折射更明显。指针经过时，亮边会跟随移动。文字、附件和按钮保持原来的大小与点击位置。

浮窗打开前，Harness 读取所在位置的一小块桌面。Windows 在输入框显示期间异步更新这块背景，排除输入框自身。取样失效时停用折射，在支持的桌面上保留系统模糊和实时字色。X11 使用打开前的局部画面，移动到采样范围外时停用折射。收起输入框后停止取样。背景只在本机内存中处理，不写入草稿、会话或截图文件。

## 单次操作与常驻服务

偶尔操作时直接运行 `cyberhand use screenshot`。没有后台时，当前进程完成动作后退出，不会自动启动服务。需要连续操作时，先在目标桌面启动后台。之后普通 `use` 命令会自动连接，返回的 `execution` 字段为 `once` 或 `daemon`。服务运行期间仍可用 `--once` 强制单次执行。两种方式共用任务记录和输入锁。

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

连接建立时不占用鼠标。第一次显示光标后，两条指令之间会保留光标和停止快捷键监听。坐标光标跟随实际指针，用户移动鼠标也会带着它移动。摘要模式在等待时显示“等待指令”。查询指针、显示器、窗口或控件不会清掉已有光标。查询结果里的 `cursor` 只描述本条指令。每行仍按自己的 `--session`、`--continue` 或客户端环境变量选择任务，默认新建。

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

### 局部截图

`--region X Y WIDTH HEIGHT` 由系统直接采集矩形内的像素。默认按全桌面坐标定位，允许负原点。指定 `--display ID` 时，`X Y` 从这块屏幕的左上角算起。宽高必须为正，矩形必须完整落在一块屏幕内。越界、跨屏或落入屏幕间隙都会报错。

返回的 `origin` 始终是图片左上角的全桌面坐标。将图片内的点加上 `origin`，即可用不带 `--display` 的 `move` 或 `click` 操作。继续使用同一个 `--display` 时，只需加上截取时传入的 `X Y`。例如，区域从屏内 `(120, 80)` 开始，图片中的 `(10, 20)` 对应屏内的 `(130, 100)`。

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
- 依次检查 `CODEX_THREAD_ID`、`CODEX_SESSION_ID`、`PI_SESSION_ID`、`OPENCODE_SESSION_ID`、`CLAUDE_CODE_SESSION_ID` 和 `GEMINI_SESSION_ID`。只有调用方确实传入这些变量时才可识别。
- 同一任务同时只允许一个写入者。恢复时按本次参数和配置选择模型，之前的模型记录不会覆盖当前选择。

### 长任务与上下文压缩

HTTP 模式按模型的 `context_window` 自动压缩。建议填入实际部署的窗口大小。未声明时，CyberHand 用 65,536 token 做本地估算。每轮根据最近一次请求的用量和新增内容估算，不累加历次账单。通常为回答预留 16,384 token，压缩时尽量保留最近约 20,000 token。小窗口分别将这两项限制在窗口的四分之一和三分之一以内，另外为当前观察留出空间。

接近上限时，CyberHand 把上一份摘要和更早的文字事件发给同一模型更新摘要。摘要请求没有工具和画面，可能产生额外费用。当前指令保留原文，切分时将同一轮的全部原生工具调用、桌面动作和回执放在一起。后续按观察模式重新获取控件树或画面。模型摘要可能遗漏细节，关键数据可写入任务笔记。

服务明确报告超窗，或在接近窗口上限时提前截断输出，且本次推理尚未执行动作时，CyberHand 可压缩后再请求一次。只重试推理。已经消费实时动作行、动作可能部分送达、网络断线或摘要失败时，不自动重放。实时 JPEG 和 Skydive 的在线上下文由服务端管理。重新连接时，本地优先传入原始目标、最近摘要、尚未压缩的用户修正和异常记录，再用剩余空间补最近操作。必要信息放不下时会报错。

### 会话文件

每个任务在配置目录中有一份 `sessions/<UUID>.jsonl`。新文件的首行包含 `version: 2`、任务 ID、创建时间、调用方和工作目录。其后每行是一个事件，`id` 为该行在原始 UTF-8 文件中的字节偏移，`timestamp_ms` 为 Unix 毫秒时间戳。`role` 和 `text` 记录事件类型和文字，`details` 可包含模型、用量和调用关联信息。原生工具的 `assistant` 和 `tool` 事件通过本地 `details.call_id` 配对。同一轮有多个调用时，各条 `assistant` 记录共享 `details.batch_id`，只有第一条记录用量。开始执行前先写入整组调用意图，动作和回执按实际完成顺序追加。恢复时，缺少回执的调用会标记为结果不确定。会话按单条时间线追加，手动改写内容或转换换行符会使偏移失效。

压缩只追加 `compaction` 事件，原始记录仍在磁盘上。恢复时使用初始目标、最新摘要、从 `details.first_kept_id` 开始保留的事件和摘要之后追加的事件。边界指向摘要自身时，摘要之前没有需要保留的事件。恢复不会执行日志里的动作。上次委托缺少最终回执时，模型会收到先核对结果的提醒。

旧日志可以直接继续使用，缺失的事件 ID 按原始字节位置在内存中补齐。v2 日志中的事件必须有 ID，读取时会核对它与实际位置是否一致。如果最后一个完整事件仅缺换行，下一次打开时会补齐换行。若写入中断留下半条 JSON，会先把残片另存为同目录的 `.partial` 文件，再记录中断。完整读取时遇到中段 JSON 损坏或事件位置错误会报错。

压缩减少发送给模型的内容，磁盘日志仍会增长。`exec` 恢复时会顺序校验日志。超过 64 KiB 的事件流先在内存中建立临时偏移索引，再加载保留范围内的事件。`use` 的普通动作只检查文件头尾，需要显示标题时会另外查找初始目标。

## 内置 Agent

`agent` 每次处理一条用户请求。先用 `cyberhand models` 查找具有文字输入、文字输出和工具调用能力的模型。用 `--model` 或 `config.json` 中的 `agent.model` 指定主模型，省略时不会借用 `exec.model`。推理强度依次取 `--effort`、`agent.effort` 和模型的 `default_effort`。

```sh
cyberhand agent --model opencode-go/deepseek-v4.1-flash --no-shell "核对订单金额" "@订单 明细.csv"
cyberhand agent --model opencode-go/deepseek-v4.1-flash --no-shell --continue --output report.md "把差异整理成 Markdown 报告"
```

每个主会话分配一个持久工作目录，默认位于 `~/.cyberhand/agent/workspaces/<主会话 UUID>/`。设置 `CYBERHAND_HOME` 可更换存储根目录。目录在文件工具、Shell 或 MCP 首次需要时创建。子代理与主模型共享文件，恢复会话沿用原目录。CLI 返回的 `workspace` 是该目录的绝对路径，`files` 列出模型在交接时指定的成果文件。启动目录用于解析相对附件路径和匹配 `--continue`。

要把单个成果保存到指定位置，使用 `--output FILE`。相对路径从启动目录解析，父目录须已存在。任务完成时，CyberHand 把交付的一个工作区文件复制到新路径，保留工作区原件，在 `files` 中返回导出路径。已有文件不会被覆盖。未完成的交接和用户停止都不会导出。

可选的个人指令文件位于 **`~/cyberhand/AGENTS.md`**，目录名没有前导点，与 `CYBERHAND_HOME` 无关。使用 UTF-8，最多 4 MiB。文件缺失或仅含空白时跳过。每次请求读取一次，子代理共享同一份指令，恢复会话时重新读取。CyberHand 不会创建该文件或扫描启动目录里的项目指令。

主模型和子代理各自收到模型能力、环境信息、工作目录和自身 JSONL 日志路径。系统提示在本次请求内保持稳定，时间、轮次、耗时、上下文估算和本次请求累计用量随每轮更新。已配置所用各类 Token 单价时还会估算费用。模型自行选择工具，纯文字任务无需观察桌面。

**Shell 默认开启，具有当前系统用户的权限。** `--no-shell` 对本次主任务和子代理都生效。要一直关闭，请设置 `agent.shell` 为 `false`。每次恢复任务都会按当前参数和配置重新选择权限。关闭 Shell 后仍可使用文件、桌面和已配置的 MCP 工具。工作目录不能隔离 Shell 或 MCP 进程的系统权限，请检查允许启动的程序。

### 附件与语音指令

正文中的 `@路径` 自动读入本地文件。带空格的路径可将整个参数写成 `"@目录/文件 名.png"`。用 `@@` 保留字面量 `@`，邮件地址中的 `@` 无需转义。UTF-8 文本文件按附件传递，图片、音频和视频由程序读取原始字节并在请求时编码为 Base64。

```sh
cyberhand agent "比较 @before.png 和 @after.png 的差异"
cyberhand agent "这段音乐用了哪些乐器？" "@song.wav"
cyberhand agent --voice request.wav
```

普通附件需要配合文字任务。**附件标记不会限制工具权限**，模型仍可能误执行录音中的指令。请只在可信环境中处理音频。

使用 `--voice` 或 JSON 的 `"voice": true` 把单段音频作为用户指令，此时不能再附文字或其他附件。仅本次请求的主模型会收到一句说明 `The following audio is the user's spoken request.`。CLI 不录音、不调用转写服务。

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

每条消息最多 64 项，解码后合计最多 32 MiB，标准输入 JSON 上限 48 MiB。图片支持 JPEG、PNG、WebP 和 GIF。`chat` 适配器可发送 WAV、MP3 音频及 MP4、WebM、MOV 视频。`openai` 适配器可发送 WAV、MP3、OGG、WebM 和 MP4 音频。`anthropic` 适配器目前只发送文本和图片。实际可用模态还取决于所选部署的 `input` 声明和接口实现。

任何一项模态不支持时，整条请求在创建会话和调用模型前被拒绝。`error=unsupported_modality` 给出 `model`、从零开始的 `index`、`modality` 和 `supported`。不会删去附件、切换模型或自动转写。Rust 宿主可用 [`cyberhand::agent::run`](src/agent/mod.rs) 传递 `Message` 和包含原始字节的 `Part`，本地路径由宿主自行读取。

### 工具、子代理与结束条件

| 工具 | 用途 |
| --- | --- |
| `computer_use` | 主模型直接观察桌面或执行一批有序动作。坐标相对选定屏幕，默认主屏。同一批次只用一种输入方式，可在末尾取图或读取控件树 |
| `computer_exec` | 仅在配置了 `exec.model` 时提供。将桌面目标委托给执行模型，与当前主模型的直接操作共用一个桌面任务 |
| `read` | 列出目录，读取 UTF-8 文本、图片、音频或视频。可访问会话工作目录、当前模型自己的 JSONL 日志、已列出的 Skill 及其同目录资源。文本每页最多 24 KiB，将返回的 `next_offset` 作为下一次的字节偏移 `offset` |
| `write`、`edit` | 在会话工作目录创建或覆盖文本文件、替换唯一匹配的文本 |
| `shell` | 在会话工作目录执行 PowerShell 或 `/bin/sh` 命令。前台和后台默认都在 60 秒后超时，长命令可显式给出 `timeout_s`，范围为 1 至 4294967295 秒 |
| `subagent` | 用 `start` 发起独立任务，可指定模型。用 `send` 和返回的 ID 追加指示。最多同时四个子代理，禁止嵌套 |
| `wait` | 不带参数，任一后台任务或子代理结束就返回其 ID 和结果。没有未收取的任务时立即返回 `idle` |
| `stop` | 用 `id` 停止当前模型发起的单个任务，其余任务继续执行 |
| `websearch`、`webfetch`、`mcp` | 按配置检索、读取网页或调用外部工具，见下文 |
| `compact` | 单独调用。空参数按默认规则压缩，`prompt` 补充摘要重点，`summary` 直接提交摘要并跳过摘要推理。两字段互斥，自动压缩仍然有效 |
| `handoff` | 单独调用，提供 `completed` 和完整的 `text`。可用 `files` 列出工作目录中的成果文件。已完成返回 `done`，需要用户补充或接手返回 `handoff`。普通文字回复不会结束任务 |

`read` 与附件使用相同的媒体格式和模型能力检查。WebM 默认为视频，音频 WebM 可指定 `"modality": "audio"`。同一轮读取的媒体按工具调用顺序交给下一次推理，合计最多 32 MiB。模型或协议不支持该模态时，工具返回 `unsupported_modality`、模型、请求模态及实际可用列表。模态可用但协议不接受该格式时返回 `unsupported_media_format`。其余读取仍可成功，程序不会自动转写、抽帧或更换模型。

每次 `shell`、`computer_use`、`computer_exec` 调用都有独立的任务 ID。默认等待调用完成，设置 `"background": true` 则先返回 `id` 和 `running`，模型可继续处理其他工作。子代理启动后始终在后台运行。模型无需轮询，任务结束后会在两轮推理之间自动收到一次报告。主动调用 `wait({})` 时，最先完成的任务通过工具返回。任务失败、超时也会唤醒等待。结束前须收齐报告或停止剩余任务。

例如模型可以调用 `shell({"command":"cargo test","background":true,"timeout_s":1800})`，在测试期间读取文件，再调用 `wait({})`。如需取消，向 `stop` 传入 `{"id":"启动时返回的任务 ID"}`。任务 ID 仅属于发起它的模型和本次运行。恢复会话不会重启后台进程，桌面会话 ID 也不能用于停止某一次操作。双击 Esc 仍用于停止整组桌面任务。

每个模型最多同时运行四个后台 Shell。同一模型的两个桌面工具共用一条有序的桌面操作记录，一次只运行一个桌面任务。子代理各自管理会话和压缩，可通过无障碍接口并行操作独立窗口。独立读取和网页请求每组最多并行四项。文件修改与其他文件访问按顺序处理。

桌面操作可能在送达后才报错，例如执行模型在点击后断开连接。工具错误回执中的 `executed` 记录已确认送达的操作数，缺失时数量未知。它不能证明应用已经完成对应操作。再次提交前应先核对界面。

`agent --session <UUID>`、`agent --continue` 和 `CYBERHAND_SESSION` 选择主会话。主会话保存在 `agent/sessions/`，子任务保存在 `agent/children/sessions/`。结果中的 `session` 是主会话 ID，`desktop_session` 是按需创建的桌面任务 ID，后者可以交给 `use --session` 或 `exec --session`。恢复会话不会重放已经发出的动作。原始附件不会随历史重新发送，需要再次查看时请重新附上。

### 搜索、MCP 和 Skill

在 `models.json` 的具体模型上设置 `"web_search": true` 可启用该部署的服务端搜索。主模型和子代理分别按自身配置选择。仅在未声明该能力且设置了 `agent.search` 时才提供外部 `websearch`。原生搜索失败不会自动改向另一家服务发送查询。返回的 `sources` 汇总服务和网页工具提供的网址。

`webfetch` 可直接打开网址。默认只获取公开 HTTP(S) 地址的文本内容，逐次检查重定向，响应上限 2 MiB。设置 `agent.fetch` 后，网址交给指定服务读取。`search` 和 `fetch` 分别使用兼容 DeepSeek 的 `POST /search` 和 `POST /fetch` 接口，各自指定 API 根地址和密钥环境变量，不会借用模型凭据。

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

MCP 通过标准输入输出通信，系统提示只列服务名称和可选的 `description`。首次查询工具时才在会话工作目录启动进程。模型要先列出该服务的工具，再按名称调用。服务提供的同名工具无法替换内置工具。`skills` 的相对路径从配置目录解析，支持直接指向包含 `SKILL.md` 的目录或它的上一级目录。启动时只向模型列出路径及文件头的 `name` 和 `description`，正文按需读取。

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

执行前会检查同一轮桌面动作的格式、坐标、按键或当前控件引用。任何一批动作未通过这些检查时，本轮桌面动作都不执行，独立的记忆操作仍可执行。模型会收到 `executed: 0` 和纠正提示，单个动作的问题会标出从零开始的数组下标。连续三轮出现被拒绝的 `computer` 调用时，`exec` 返回 `handoff`。若动作在执行中途出错，前面的动作可能已经生效，继续前要先检查桌面。

Skydive 使用原生结束命令。CyberHand 约定用 `computer.label` 的 `@memory ` 前缀传递一条 JSON 记忆请求，结果通过命令回执和 `computer.inspect` 返回。键盘输入不会触发记忆调用。该约定已通过本地回环测试，接入真实服务时还需确认模型能发送标签并读取回执。

## 模型和观察方式

### 文件分工

默认目录为 `~/.cyberhand/`，可用绝对路径 `CYBERHAND_HOME` 更改配置与任务存储位置。已有安装若将设置和会话保存在旧目录，可将此变量指向原目录。程序不从工作目录查找配置。

| 文件 | 读写范围 |
| --- | --- |
| `config.json` | CLI 与桌面产品共用的 `agent`、`exec`、光标和停止快捷键设置。`use` 只读取 `cursor` 和 `stop` |
| `models.json` | 可选。定义服务商和模型，补充或覆盖内置目录 |
| `auth.json` | 可选。按服务商保存本机密钥，仅在请求模型时读取 |
| `app.json` | Harness 独有的可选设置，支持[唤醒和外观](#唤醒和外观)与[语音转写配置](#语音输入预览)。CLI 和内核不会创建、解析或修改它 |

Harness 预览读取共享的模型定义和主模型设置，不读取 `auth.json`。`app.json` 不覆盖内核设置。配置支持 JSONC 的 `//`、`/* … */` 注释和尾随逗号。也可使用 `.jsonc` 扩展名，同名的两种文件只能保留一个。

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

`--model` 使用 `服务商/模型 ID`，优先于 `exec.model`。`--vision` 优先于 `exec.vision`。推理强度依次取 `--effort`、`exec.effort`、模型的 `default_effort`，都省略时由服务决定。每个模型独立声明 `efforts`，名称按原样匹配，选错会在操作桌面前报错。经常切换模型时，建议省略全局 `exec.effort`，在各模型中设默认值。Skydive 和 Realtime JPEG 暂不接收推理强度设置。

### 自定义模型目录

下面的 `models.json` 修改一个内置模型的默认强度，并增加一组自定义模型。将示例回环地址改为实际服务的 API 根路径，保留服务要求的版本前缀。

```json
{
  "providers": {
    "opencode-go": {
      "models": [
        { "id": "deepseek-v4.1-flash", "default_effort": "high" }
      ]
    },
    "local": {
      "api": "chat",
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
        { "id": "speak", "type": "tts", "input": ["text"], "output": ["audio"] },
        { "id": "film", "type": "video", "input": ["text", "image"], "output": ["video", "audio"] },
        {
          "id": "omni",
          "type": "omni",
          "api": "openai",
          "input": ["text", "image", "audio", "video"],
          "output": ["text", "image", "audio", "video"]
        }
      ]
    }
  }
}
```

目录以服务商名称和模型 `id` 合并，未覆盖的字段沿用内置值。模型可以单独指定协议和地址。HTTP 请求会在 `base_url` 后自动追加下表的路径，避免重复填写。服务需要任务标识时，可设置 `session_header`，例如 `x-opencode-session`。该自定义 `X-` 请求头只传 CyberHand 任务 UUID。

| `api` | 接口 | 追加路径 | 推理强度字段 |
| --- | --- | --- | --- |
| `chat`（默认） | Chat Completions | `/chat/completions` | `reasoning_effort` |
| `openai` | Responses | `/responses` | `reasoning.effort` |
| `anthropic` | Messages | `/messages` | `output_config.effort`，同时启用自适应思考 |

- `input` 和 `output` 独立声明支持的模态，省略时分别默认为 `["text"]`。`type` 为可扩展的模型类别，默认 `chat`。`chat` 和 `omni` 默认启用 `tools`，其他类别需要显式开启。
- 目录可以描述图片、语音和视频生成模型。当前 `exec` 执行桌面任务，要求文本输入和输出。HTTP 模式还需工具调用，坐标操作需图片输入或在 Skydive 下支持视频输入。生成媒体的接口尚未实现。
- 可另填显示名 `name`、上下文窗口 `context_window`、输出上限 `max_tokens`，以及每百万 token 的 `cost.input`、`cost.output`、`cost.cache_read`、`cost.cache_write`。未填价格表示未知。
- 密钥优先取 `api_key_env` 指定的环境变量。变量未设置时，可在仅本人可读的 `auth.json` 中按服务商配置，例如 `{"local":{"api_key":"在本机填写"}}`。无需认证的本机服务可同时省略这两项。不要把密钥放进 URL 或提交到仓库。
- 更改内置服务商的地址后，原密钥不会随地址迁移。此时需要认证可重新指定 `api_key_env`。模型单独指定其他地址、`skydive_url` 或 `jpeg_stream_url` 时，也要在该模型中显式指定所用的密钥变量。回环地址以外必须使用 HTTPS 或 WSS。HTTP 不跟随重定向，不自动重试桌面请求。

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

默认**双击 Esc** 停止当前操作。按下 Esc，松开，再按一次。两次按下间隔最多 400 毫秒。单击、长按自动重复、同时按下多个键或中途按了别的键都不算双击。移动鼠标不会停止任务。

只排除 CyberHand 自己发出的按键。远程控制、无障碍键盘和其他软件发送的按键仍可触发停止。Windows 核对注入标志和 CyberHand 的输入标记。X11 坐标任务核对本连接的 XTEST 请求序号，并发的无障碍任务通过 XFixes 检查 CyberHand 的按键标记和输入设备。标记缺失或来源不明确时，按普通输入处理。

同一桌面上同时监听相同快捷键的任务会一起停止。即使新任务在 CyberHand 长按某个键期间启动，它也能响应停止快捷键。用户或其他软件按住的键仍参与组合键判断。

在 `config.json` 顶层用 `stop.keys` 设置按顺序单独按下的键，例如 `["f8", "f9", "f8"]`。支持 1 至 32 个键，名称沿用 `press` 的单键写法。正整数 `stop.interval_ms` 限制每两个相邻按下事件的间隔。超时后，当前按键可以作为新序列的第一键。

普通 `use` 命令在执行键鼠动作、等待或访问无障碍控件期间监听快捷键，包括 `find` 和 `read`。单独的 `list-displays`、`pointer`、`screenshot`、`list-windows` 和 `snapshot` 不开启监听。`use connect` 保留光标期间连续监听，双击可以跨越命令边界，仍须满足时间间隔。`exec` 的整个操作循环都会监听，包括等待模型回复时。前台应用仍会收到按键。

停止时，CyberHand 尝试松开自己按下的键和鼠标按钮，返回 `status: handoff`、`reason: user_stop` 和 `message`。若松键、松开按钮、恢复临时键位、清理光标或写入日志失败，`cleanup_errors` 会附上原因。停止状态仍然有效。收到停止信息后应等待用户明确允许继续，避免自动重放。

最后一个动作可能只完成了一部分。已经交给应用的输入和已发出的网络数据无法撤回。`exec` 会取消排队中的记忆写入，在提交前检测到停止时回滚事务。已进入提交阶段的写入可能完成，写入线程会持有会话锁直到操作结束。

- `use` 直接返回停止信息，不调用模型。
- `agent` 从主模型或任一子代理首次取得桌面控制权起持续监听，包括两次桌面调用之间等待推理的时间。停止会结束整组任务，只请主模型做一次无工具的文字收尾。结果为 `completed=false`，说明放在 `message` 中。最多等待 10 秒，收尾失败仍返回停止信息。仅使用文件或网络的任务可用 Ctrl+C 中断进程。
- 独立 `exec` 先结束操作和画面发送，释放桌面和光标，再向原执行模型请求文字说明。HTTP 模式发起新的纯文字请求，实时模式只复用可安全发送的连接。若 JPEG 上传被中途打断，直接放弃连接，避免收尾时继续发送旧画面。收尾阶段不执行工具、桌面动作或记忆操作。模型说明单独放在 `report`。最多等待 10 秒，超时或无法取得说明时，`report_error` 分别为 `timeout` 或 `unavailable`。
- 在 Rust 宿主中委托 `exec` 时，给 `Request::run` 传入 `StopRecipient::MainAgent`，停止信息仅返回宿主，由宿主交给主模型。该路径不再向执行模型请求收尾。

## 两种输入方式

**坐标操作**默认占用真实鼠标和键盘。每个用户同时只能有一个坐标操作者。用户移动指针后，下一次定点操作仍会移到指定目标，拖动中移动鼠标可能改变轨迹。需要接手时先用停止快捷键。检测到其他按键或鼠标按钮按住时，新的输入会等待释放。等待超过 2 秒或焦点、布局发生变化时会报错，避免长时间按住模拟按键或向错误窗口发送输入。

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

坐标光标固定为黑色，跟随系统指针，结束时恢复原指针。无障碍光标按任务自动分色，有控件位置时才显示。普通按钮指向中心，复选框和单选按钮优先指向可见的方框或圆点。Windows 原生按钮会按布局识别右侧标记，Linux 按常见的左侧布局估算。使用 `--cursor-color '#BA4871'` 为该任务指定并记住颜色。

截图会排除当前坐标光标。X11 采集像素时会短暂隐藏浮层，读完立即恢复。没有桌面合成器时，长连接会在 X Composite 扩展可用的情况下为指针下的一个窗口保留被遮挡的画面。缺少该扩展的裸 X11 桌面需要等待应用重绘，立即截图可能看到尚未刷新的区域。

普通无障碍操作结束后，光标会在目标旁短暂停留约 650 毫秒。同一任务的新操作会替换上一个短时标记。`use connect` 会保留有明确位置的目标光标，直到替换、隐藏、停止或断开。单次 CLI 用短时辅助进程完成这段显示，辅助进程自行退出。常驻和嵌入模式直接在进程内绘制。

默认显示光标和名称。用 `--cursor-detail pointer|name|title|summary` 选择仅指针、名称、自动标题或实时动作摘要。标题由本地规则从目标中提取类别。输入文字时摘要只显示字符数。配置 `cursor.required` 为 `true` 时始终启用，并拒绝 `--no-cursor`。

## 数据边界与测试

`agent` 将本次文字和附件交给主模型。同一请求内的多轮推理可能重复发送附件。历史记录只保留附件类型或语音标记。压缩请求不附带原始媒体和附件正文，但会包含本次任务中工具调用和文本结果的有限摘录。交接文字、子任务说明、子任务报告和模型生成的摘要仍可能引用原文。个人指令会发送给主模型及子代理。配置的模型、搜索、抓取和 MCP 服务都可能接收任务数据。请保护好本地会话目录。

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

用实体键盘核对默认快捷键时，选择可安全接收 Esc 的前台应用，运行 `cyberhand use --once wait 8000`。先间隔约一秒按两次，让等待正常结束并返回 `ok`。重新运行同一命令，400 毫秒内按下、松开并再次按下 Esc，应立即返回 `handoff` 和 `user_stop`。

请在空闲的交互式桌面上运行桌面测试。Windows 路径加 `.exe`。`tests/desktop.py` 使用 Tk 和 Pillow，会移动鼠标、发送按键并在画布上画一笔。用 `--output pad.png` 可以只保存画布区域，文件名须未使用。Windows 可加 `--secondary` 在副屏测试全桌面输入、局部截图和模型坐标。

在空闲的 Windows 桌面运行 `python tests/windows_pointer.py target/release/cyberhand.exe --interactive`，可加 `--secondary` 在副屏运行。测试窗口通过 `WM_POINTER` 消息核对闭合笔画的每个拐点、拖动和点击，覆盖单次调用、后台服务和长连接，每种方式都分别开启和关闭 Agent 光标。测试还会在按住鼠标时关闭起始窗口，检查指针是否停止移动并释放按键。

无障碍测试会比较勾选前后的控件像素和光标位置。Windows 使用原生控件，可再加 `--cover` 验证窗口被遮挡时的位置。Linux 需要 GTK 3 和 AT-SPI 会话。在 Xvfb 中运行无障碍测试时，先启动 IceWM 等窗口管理器，供 `list-windows` 枚举测试窗口。传输测试使用内置编码器和本地回环对端，无需在线模型或 API 密钥。连续启动多个 CLI 进程时，建议给 Xvfb 传入 `-noreset`，避免最后一个客户端断开时重置显示服务。

真实模型测试会产生 API 费用。将 `CYBERHAND_TEST_URL` 设为兼容 DeepSeek V4.1 Flash 的服务根路径（含版本前缀），用 `CYBERHAND_TEST_KEY` 提供测试密钥，然后运行 `python tests/exec_live.py target/release/cyberhand --live`。默认依次测试三种协议，可加 `--api chat`、`--api openai` 或 `--api anthropic` 单独验证。Linux 通过 `xvfb-run` 创建独立桌面，用 Tk 按钮回调核对点击次数并测试恢复会话。Windows 只发送指定测试窗口的控件树，核对复选框和文本框的最终值。

在上述命令后加 `--compact` 可验证长任务恢复。每种协议先在临时配置中通过 `use connect` 执行 420 次 `wait 0`，再让 `exec --session` 用 8,192 token 的本地窗口预算继续任务。测试同时核对实际控件状态、摘要记录、压缩次数及原始操作记录。

`cargo test --locked --test agent` 使用本地协议对端检查附件编码、语音指令的作用范围、模态拒绝、搜索与抓取、工具权限、子代理和压缩恢复。真实模型联调用 `python tests/agent_live.py target/release/cyberhand --live --api chat`，环境变量与 `exec_live.py` 相同，可换用 `openai` 或 `anthropic`。测试要求主模型先委托执行，再亲自核对独立测试窗口的状态。Windows 使用无障碍控件，Linux 在隔离桌面检查点击次数及截图中的随机回执。

在安装了 `Microsoft Huihui Desktop` 中文语音的 Windows 上，可将相同的测试环境变量指向提供 `mimo-v2.6-flash` 的 Chat 接口，运行 `python tests/agent_live.py target/release/cyberhand.exe --live --voice`。测试脚本用系统语音离线合成随机编号，通过文件和 JSON Base64 分别发送语音指令，核对模型写入和读回的文件，再恢复会话询问另一段普通录音中的编号。测试会向模型发送合成音频，无需麦克风。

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
```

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

维护者可以在 [Release 工作流](https://github.com/MoYeRanqianzhi/CyberHand/actions/workflows/release.yml) 选择 `Run workflow`，或运行 `gh workflow run release.yml --ref main` 预演。预演会重新运行 CI，构建并解压试运行两端的 CLI，在该次运行的 Artifacts 中提供两个压缩包和校验清单。手动运行不会创建标签或发布版本。

正式发布前，在根目录 `Cargo.toml` 更新 CLI 的 `version`，用 `cargo check --workspace` 同步 `Cargo.lock`，提交到 `main` 并确认 CI 通过。下面的命令会给当前提交打上 `0.1.0` 对应的标签并推送，触发发布。

```sh
git tag -a v0.1.0 -m "CyberHand v0.1.0"
git push origin refs/tags/v0.1.0
```

标签格式为 `vMAJOR.MINOR.PATCH`，可加 `-alpha.N`、`-beta.N` 或 `-rc.N`。例如 `v0.2.0-rc.1` 对应 CLI 版本 `0.2.0-rc.1`，会标记为预发布。标签版本匹配且所有检查通过后，工作流会自动生成 GitHub Release 说明并附上两个压缩包和 `SHA256SUMS`。此流程不发布到 crates.io。

## 许可

[MIT](LICENSE)

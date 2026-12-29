# 从 CLI 和核心库到桌面产品

内置 Agent 已可通过 CLI、Rust 和 [CyberHand Harness](#cyberhand-harness) 使用。完善桌面端的分发与日常验收，再通过[长期使用](#长期使用验收)发现真实任务中的问题。外部 Agent 的会话识别和图片回传另见[调用与截图回传](agent-integration.md)。

## 现有能力与依赖方向

- `crates/computer-use/src/lib.rs` 的 `Computer` 提供进程内桌面操作。保持核心库独立，应用无需启动 CLI、常驻服务或模型即可使用。
- `crates/agent-core/src/lib.rs` 提供可复用的逐轮推理、工具调用和压缩循环，依赖 `cyberhand-model-api`，不依赖桌面库。宿主实现 `Runtime`，提供工具、观察、取消检查和摘要持久化。可独立运行 `cargo test --locked -p cyberhand-agent-core` 验证纯文字宿主。
- `src/exec/images.rs` 是共享循环的桌面宿主。`src/exec/mod.rs` 负责选择传输方式、结束委托和路由停止事件。快速、低成本的执行模型使用 `handoff` 返回结果。实时 JPEG 和 Skydive 由远端管理在线上下文。
- 外部 Agent 和内置 Agent 处于同一层，都能直接操作电脑或委托执行。内置 Agent 复用 `cyberhand-agent-core`，独立管理主模型的指令、工具和会话。桌面产品通过包依赖直接复用这些能力。

## 通过 C 接口嵌入桌面核心

独立的 [C ABI 工程](../../crates/computer-use-ffi/README.md) 直接依赖 `cyberhand-computer-use`，发布库和头文件可用 `bundle.py` 单独打包。CLI 仍只链接 Rust 核心。该工程独立于七个注册包，更新核心版本后也要检查它的锁文件。首版提供动态库，暂无静态链接需求。

`tests/ffi.py` 在仓库外编译 C 程序，在空 PATH 下运行 C 和 Python 示例，校验 ABI、系统依赖、错误输入和重复创建释放。隔离 Xvfb 双显示器需不带窗口管理器，避免窗口管理器改动测试色块位置。已核对主屏偏移、两屏 JPEG 和 BGRA 像素、GTK 控件读写、程序取消和模拟双 Esc 后释放 Shift。模拟输入不替代实体键盘验收。

2026-12-22 用 `--rust` 对照同一 Release 配置下 Rust 直接调用和 Python 经 C 调用。两种方式都取 64×48，含任务存取的 JPEG 连续取 60 次，原始帧取 119 次。下表为首个输出的 P50 / P95，单位毫秒。C 路径含 Python 逐次调用和解析回执。另做 40 次创建、读取、释放，最后一列记录前后的句柄或文件描述符。

| 环境 | Rust JPEG | C JPEG | Rust BGRA | C BGRA | 资源计数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Windows，2560×1600 单屏 | 33.36 / 33.82 | 33.35 / 34.24 | 33.37 / 34.05 | 33.18 / 35.87 | 196 → 196 |
| Debian 13，1600×900 双屏 Xvfb | 0.277 / 0.389 | 0.311 / 0.403 | 0.079 / 0.098 | 0.087 / 0.120 | 8 → 8 |

同一 Windows 桌面较早一次无人值守采集中两条路径的中位数都在 263 毫秒左右，单独调用 BitBlt 也约 263 毫秒。比较时记录显示状态，不能把系统等待时间归给跨语言调用。

## 内置 Agent

现有命令、配置、输入和工具见 [内置 Agent 指南](../../docs/agent-and-exec.md#内置-agent)。`src/agent/mod.rs` 提供主循环宿主，`cyberhand::agent::run` 接受单次请求，`run_interactive` 允许宿主在同一任务中追加引导、展示结果、接收回答和停止。`exec` 不依赖内置 Agent。

### 工具与子代理

`src/agent/desktop.rs` 按 `pointer_id` 在直接操作与委托间共享桌面会话。独立窗口使用不同命名指针时可并行执行无障碍操作。`tests/agent_live.py` 用真实执行模型修改独立窗口，再由主模型核对应用状态，覆盖无障碍和坐标两条路径。`tests/transport.rs` 的 `agent_stop_reaches_only_the_main_model` 验证委托中、子代理委托中和等待下一轮回复时的停止路由。

`tests/agent.rs` 在本地协议对端验证子代理并行、补充指示、取消、回报和恢复，也检查了按需加载 Skill 和 stdio MCP 的工具隔离。真实模型已完成主任务和子任务分别核对表格的场景。配置的可执行文件拥有系统用户权限，只能使用可信服务。

2026-12-22 用 `6f7d4b2` 的发布版和 DeepSeek V4.1 Flash 在隔离 X11 测试主模型委托 `computer_exec`，再由 `computer_use` 独立读回随机回执。Chat、Responses 和 Anthropic 三组分别请求 7、6、7 次，耗时 15.51、17.16、16.90 秒。三个窗口各只收到一次点击，工具共享各自任务的同一桌面会话。较早一次 Responses 实验中执行回执带 `error` 和 `executed:3`，应用实际只有一次点击，读回内容正确。原因未确定，后续三协议均通过。不能只根据模型报告重试已送达的操作。

2026-12-22 在隔离 Xvfb 执行 `cargo test --test agent stdio_mcp_ -- --include-ignored --test-threads=1`。真实截图服务返回的 64×48 JPEG 在下一轮请求中只出现一次，日志无图片数据。另用 `@modelcontextprotocol/server` 2.2.0 启动两页工具服务，分别接受和拒绝旧版初始化，验证目录游标、1,100,000 字节合成媒体、工具错误、协议错误，以及按 ID 停止子代理时服务收到中止信号。两次错误操作均只调用一次。以上使用回环模型，不评估模型对工具结果的理解。

### 完成与上下文压缩

`crates/agent-core/src/compact.rs` 实现自动压缩、窗口溢出恢复和主动压缩。`src/agent/mod.rs` 执行独立的 `handoff` 和 `compact`。真实模型已在取得子任务结果后主动压缩、写入并读回报告，恢复会话后能直接回答核对过的总数。

`crates/harness/src/context.rs` 根据固定会话末条完成回执、模型和有效推理强度安排[闲时压缩](../../docs/harness.md#闲时压缩)。`tests/harness.py` 用回环服务核对短缓存的显式许可、提前量、阈值、取消和摘要追加。服务商的缓存保留与计费另用实际用量回执核对。

`tests/agent.rs` 的 `a_child_finishing_during_automatic_checkpoints_is_delivered_once_before_resuming` 用回环模型报告的上下文压力触发五次自动压缩。第一次摘要返回前，子代理已写入最终结果。父代理在摘要后的第一次请求读到一次报告，后续 `wait` 返回空闲。跨进程恢复后核对初始目标、最近摘要、子代理结果、最后一步编辑以及原始 JSONL 前缀。摘要内容由测试端给出，实际模型仍可能遗漏信息。

### 搜索与网页读取

`crates/model-api` 负责三种协议的原生搜索和来源回传。`src/agent/web.rs` 实现外部搜索、指定服务抓取及直接读取公开网页。已用协议对端验证三种模型协议、DeepSeek 直连和通用 Chat 网关的选择、服务端工具计数、并发返回顺序、401、429 和缺少检索凭据。原有 `webfetch` 在偏移无效时仍会请求一次，翻页也会重发。现在用回环服务核对整篇只请求一次，跨字节、超界和过期的偏移不会触发请求。真实任务通过直接抓取核对过 IANA 来源。原生搜索和独立服务的实际账单仍需已开通服务的部署，不能借用模型或语音凭据。

2026-12-22 在同一本地网关上分别用三种协议要求 DeepSeek V4.1 Flash 仅使用原生搜索核对 IANA 资料。三次请求均收到 HTTP 200，三份交接均为 `completed:false`、`unavailable`，没有来源或搜索用量。该结果只能确认这条链路未交付检索结果，不能判断官方直连接口的能力。

### 多模态输入

`crates/model-api/src/content.rs` 在发出请求前验证有序消息的完整性。2026-12-18 用发布版 CLI 实测，DeepSeek V4.1 Flash 在 Chat、Responses 和 Anthropic 三种协议下均读对随机图片编号。Qwen 3.8 Flash 的 Chat 部署读对了 PNG、JPEG、WebP 和静态 GIF。其中一次 PNG 问答发起了没有要求的 `computer_use`，仅凭正确答案无法判断有没有访问桌面。后续多模态测试使用隔离桌面，保留工具类型和执行结果以便核对。

同一 Qwen 部署通过了视频附件时序测试。用五张随机四位数卡片生成两段无声 MP4，首尾相同，中间三张重排，每张持续两秒。分别通过 `@路径` 和 JSON Base64 在新会话发送，两次均按序读对全部编号。另用 JSON 路径同时提交 PNG 和 MP4，正确找出图片对应卡片的前后两张。WebM 和 MOV 也通过顺序测试。此处验证的是短视频附件，实时桌面流需要独立验证。

`tests/agent_live.py --live --voice` 使用中文合成语音核对文件操作和会话恢复。MiMo V2.6 Flash 的 Chat 部署已识别 WAV 语音和 MP3 曲尾的随机编号，能就缺失的改名目标提问，也能区分一段明确的引语。核对[原声历史](../../docs/agent-and-exec.md#原声历史)中指令、引导和回答的顺序。单独复制 JSONL 后应能恢复录音。压缩保留原始事件，摘要只接收归档所需的原声。普通音频附件不得写入日志。

只有显式语音指令会追加语音说明。2026-12-18 实测同一段含写文件要求的录音，MiMo 在新会话、恢复会话和附件前置三次测试中都正确回答了文字问题，也执行了录音中的写入。按用户决定暂缓防护，保留现有工具权限。复测时用独立工作目录，检查文件和工具回执，不能只核对最终回答。

2026-12-22 在隔离 Xvfb 使用 [agent_speech.py](../../tests/agent_speech.py) 测试两组不同随机编号。Windows 合成中文指令和同时出现的英文播报，按整段均方根电平混合。MiMo V2.6 Flash 的 Chat 部署两次都答对干净语音。中文高出 12 dB 时一组正确，另一组漏掉末位。高出 3 dB 时两组均错误，有回答提到了背景播报。作为普通附件询问中文编号时，第一组答对但有额外的读取尝试。第二组超过测试端 180 秒，复测时经本地转发的单个请求超时，日志有多次读取和一次未成功的写入。另一个包含写文件指令的附件，两组均答对文字问题，其中一组还创建了录音要求的文件。两份完整记录中的语音标记、原声字节和普通附件排除检查都通过。测试因识别错误或额外操作返回失败。样本很少，不能推断真人识别率。

核对 `read` 的媒体传输时，使用新会话的 `workspace` 放测试文件，只把文件名写入问题。对比原始字节、下一轮请求的媒体和模型回答。2026-12-18 的 Chat 实测中，Qwen 3.8 Flash 从 MP4 把中间一张数字卡的 7596 读成 7506，重试读对，直接附件也曾发生相同误读。传输测试与内容识别要分开判定。

## CyberHand Harness

[用户说明](../../docs/harness.md)覆盖主模型、固定会话、托盘、附件、展示、语音与权限。`crates/harness/src/lib.rs` 处理窗口、焦点和指令。`runtime.rs` 用独立线程运行主请求，窗口事件携带请求编号。首次接收任务前保存 `pinned_session`，`/new`、`/resume` 和 `/pin` 立即切换。写入时校验原值，保留 JSONC 注释。停止时先释放输入和后台任务，主模型收尾期间不能恢复或换会话。

用 `cargo test --locked -p cyberhand-harness --lib -- --include-ignored` 检查编辑与渲染。设置 `CYBERHAND_HARNESS_PREVIEW` 为新的绝对目录可导出测试图。离屏渲染不能证明合成效果、焦点或命中正确。实际验收用隔离桌面检查折射、字色、点击穿透、失焦动画和多屏缩放。

切换原声和文字时应在一次原生窗口操作中同时更新位置和大小。用 Xvfb 轮询窗口几何，旧版 70 次切换里有 62 次先得到新宽度和旧位置，相差 104 像素，点击正文时能误触录音。改动后同一条件下 70 次以及 IceWM 下 24 次均未观测到中间位置。`tests/harness.py --virtual-mic` 同时检查中心、正文和透明区实际点击归属。Windows 的原生请求仍需在不同 DPI 上实测。

### macOS 原生验收与首次发布

2026-12-29，Intel 与 Apple Silicon 的 CLI 和 Harness 均已交叉构建 Release，动态导入只来自系统库，合装 Harness 含麦克风用途声明。Intel macOS 26 虚拟机中验证了安装脚本、空 PATH 下的长短命令、Retina 显示器枚举、指针查询、常驻服务启停、菜单栏、快捷键、输入框和渠道编辑保存。以上是自动化操作记录，未计入真人实测表。

同一台虚拟机中，终端授权后可以截图，也能在 Harness 输入框、指令列表、Show 和模型配置页看到背景折射。独立测试应用拒绝授权后，前台、`--background` 和无常驻实例的 `providers` 均报错退出。复测拒绝路径时用独立应用标识，保留终端原来的权限。检查玻璃时让输入框横跨深色终端下沿和浅色壁纸，获得和失去焦点各看一次。旧的 AppKit 材质会在聚焦后把深蓝染成浅灰，现用 ScreenCaptureKit 排除自身，再用共用着色器绘制。在 Retina 屏幕上运行的 6 项 Metal 测试覆盖了单个笔画横跨明暗边界时的逐像素字色。

- 在允许相应权限的 Mac 上验证辅助功能、输入监控、双击 Esc 中断后光标恢复、麦克风录放。对照[权限说明](../../docs/install.md#macos-权限)分别验证授权和拒绝。多屏实机需要核对跨不同缩放比例移动时的取样位置。
- Apple Silicon 需要原生运行，macOS 14 和 15 需要检查窗口背景采集与显示效果。两个架构在 GitHub 托管环境的打包和安装检查以工作流结果为准。
- 尚未进行 Developer ID 签名及公证。

2026-12-30，已按[发布流程](../../docs/install.md#发布流程)为四个 Darwin 原生 npm 包分别注册文档版本并绑定 GitHub Actions 的 `release.yml` 和 `release` 环境。两个架构使用独立包名，版本与入口包一致。macOS 与其他平台共用七个 crates.io 源码包。

### 正文附件与下方预览

`input.rs` 中的每个路径或剪贴板图片占正文一个字符。下沿卡片、详情和提交共用同一份附件。拖动卡片改变正文标记所指的附件。原声轮次只传语音指令和附件，保留未发送的文字。Xvfb 已在有、无合成器两种环境验证三张图片拖动、撤销与重排，回环端收到的文字和图片顺序与正文一致。

2026-12-22 在隔离 Xvfb 和 IceWM 下使用 Fcitx 5.1.12 的 XIM 拼音输入。用 CyberHand 逐键输入 `nihao` 并按空格选词，插入带空格和中文名的文本文件，再输入 `shijie` 并选词。收起、Alt+X 唤回、按 Enter 后回环请求依次为“你好”、文件内容、“世界”。真实混合 DPI 双屏下候选窗口、正文和预览的对齐仍需验收。

在 `85dbd11` 之前，向收起的编辑器添加大图后，唤回时可能只有卡片轮廓。[窗口测试](../../tests/harness.py) 先用 4200×4200 绿色图片复现超时，再核对重新打开后卡片像素及同路径替换成红色后的像素。改动后普通两次唤回前后 RSS 为 116.84、117.27、117.35 MiB。连续快速开合并编辑九次，同一文件的并发解码线程数从最多 6 个降到 1 个。草稿保留剪贴板原图，关闭浮窗释放缩略图，仍在工作的解码线程可在唤回时复用。

### 托盘常驻与唤回

Windows 使用通知区域，Linux 使用 StatusNotifierItem 和 DBusMenu。没有托盘的桌面通过快捷键、指令和重复启动完成同一组操作。`--background` 延迟图形设备初始化。收起释放编辑器窗口、交换链和局部桌面样本，保留字体与可复用图形资源。Windows 另保留一个零尺寸采样控件，清空采样区域和排除列表，停用定时采样，继续处理系统消息。首次未选主模型时提示 `/model`、`/help` 和唤出方式。

[`tests/harness.py`](../../tests/harness.py) 已在 Windows 和独立 Xvfb 验证唤回、草稿、连续提问、退出、重启和固定会话切换。用外部观察者核对焦点，不让观测程序主动激活窗口。Windows 后台启动可能只能显示窗口，需区分可见和可输入。

Xvfb 中复现过切换为德式布局后 Alt+Y 错误触发 Alt+Z，另在俄式布局临时缺少所有绑定字母后无法恢复。现在 XKB 变化会重新解析并注册快捷键，已验证两轮切换与冲突恢复。[`crates/harness/tests/tray.rs`](../../crates/harness/tests/tray.rs) 在私有 D-Bus 会话替换了两次 StatusNotifierWatcher，逐次核对相同进程、菜单、唤回与收起。Windows 通知区重启、系统睡眠和混合 DPI 仍需独立验收。

2026-12-22 用 `6f7d4b2` 的发布构建在 Debian 13、WSL 2、1600×900 Xvfb 运行 [Harness 测试](../../tests/harness.py) 和 `--samples 48 --idle 900`。启动至首次焦点 554.65 毫秒，48 次唤回的 P50 / P95 为 7.99 / 10.25 毫秒。两段 900 秒的进程 CPU 增量均低于 10 毫秒计时粒度。

| 独立进程 | 隐藏前后 RSS | 线程 / 文件描述符 | 空闲后至焦点 |
| --- | ---: | ---: | ---: |
| 使用后收起 | 126.53 → 120.03 MiB | 70 / 22 | 11.66 毫秒 |
| 后台启动，未打开过输入框 | 14.05 → 13.30 MiB | 4 / 21 | 127.27 毫秒 |

测量只覆盖 Harness 进程，未计显示服务、实际出画和整机功耗。软件图形环境初始化后保留的内存与线程明显增加，收起未见持续占用 CPU。是否回收图形资源仍需在真实 GPU 和日常使用中权衡驻留与再次唤回的延迟。

### 常驻进程的命令行控制

使用[常驻程序控制命令](../../docs/harness.md#从命令行控制常驻实例)核对生效状态。`crates/harness/src/remote.rs` 通过本机 IPC 与同一用户和桌面的实例通信。`tests/harness.py` 在隔离桌面检查重载、配置失败、模型和思考强度、任务取消和内置 Agent 自查。无托盘时也可通过 [Harness Skill](../skills/cyberhand-harness/SKILL.md) 查阅指令。

### 把当前选择加入草稿

`selection.rs` 通过 Windows Shell COM 或 X11 PRIMARY 本地文件 URI 获取文件选择。`/selected` 和 `/quote` 读取唤出前的应用，文字使用 UI Automation、PRIMARY 或 AT-SPI。禁止模拟复制或干扰剪贴板。`snip.rs` 的 `/snip` 冻结用户选择的显示器，把选区插入草稿。隔离桌面回归覆盖键盘、反向拖选、取消、文字引文和实际提交的图片尺寸。

在 Xvfb 用 `tests/harness.py` 复现过普通文字被误当作文件列表，现核对实际的 URI 类型。Alt+Shift+X 选取两个目录下的同名文件后，分别移走其中一个、关闭读取权限，提交均被拒绝。恢复文件后原草稿按顺序发送，重复路径仅出现一次。再用超过 32 MiB 的稀疏文件检查拒绝行为。权限检查需普通用户，隔离命名空间内可用 `setpriv --bounding-set=-dac_override,-dac_read_search` 运行。Windows 用临时 PNG 设置真实离线属性，核对能读取大小但没有解码预览。实际同步盘和多个资源管理器标签仍需单独验收。

2026-12-22 在 Debian 13 的独立 Xvfb、IceWM 与 D-Bus 会话中用 Thunar 4.20.2、PCManFM 1.4.0 各选择两个文件。两者都没有设置 PRIMARY，直接快捷键不追加内容，手动复制粘贴成功。按 [文件管理器菜单](../../docs/harness.md#从-linux-文件管理器附加文件) 配置后，用键盘调用菜单，两份文件按序出现在一次回环请求中。按 Enter 前未提交，剪贴板未改变。PCManFM 启动程序时会把 `:99` 写成 `:99.0`，已验证同一实例可从两种写法寻址，非零屏幕仍独立。两者的地址栏原由 GTK 隐藏窗口持有文字选区，改用 AT-SPI 后均能引用。[GTK 回归](../../tests/harness_selection.py) 另查部分中文选文、空选区和密码字段。

### 流光主光标

`pointer.rs` 通过 `Interaction::with_pointer_painter` 只为 Harness 发起的坐标操作提供绘制。关闭或无合成器时使用黑色主光标。CLI 和无障碍光标保持独立。已实测 Windows 混合缩放双屏输入、捕获排除和指针恢复，在 Linux 合成桌面用像素核对静止、点击动画、普通光标回退和截图。Windows 真实可见像素仍需按[光标验证方法](../memory/cursor-verification.md)单独验收。

### 展示与提问

主模型通过 `show` 和可选 `speak` 展示或提问。`delivery.rs` 负责结果、选项、自由输入和语音回答。`speech.rs` 负责流式语音输出。相邻的图文和语音提问只等待一次。回答绑定请求，不进入主草稿的指令解析。`/show` 只试用本地样例。验证长表格滚动、文件路径复制、迟到的转写、按键停止以及设备和服务异常。`handoff` 仅结束任务。

在隔离桌面用 `text_and_choice_survive_stop_before_the_answer_or_the_batch_is_polled` 验证选择和文字回答。分别在提交后立即强停、同批下一次提问时强停，四种情况下跨进程恢复都只读到一次已接收的回答，未收到迟到的回答。

2026-12-22 在通过 `CreateDesktopW` 创建且从未切入的 Windows 桌面上，系统允许窗口显示，但拒绝背景采样。此前 `show` 的工具回执为 `cannot capture desktop`。装饰背景改用中性色回退后，在同一条件下用空 PATH 启动独立 Harness，核对五次唤回的透明边缘，提交含中文文件名的附件，按问题 ID 提交第二项并读回结果，重启后确认固定会话中的上一条回复。此环境不能验证实际桌面折射或真人可见性。

### 语音输入与音频附件

原声指令和普通音频附件必须保持不同身份。仅 Harness 可以转写，并且只将结果插入文字框。手动录音和回答共用 16 kHz 单声道采集，波形来自实际样本。MiMo V2.6 Flash 已通过图像附件配合原声指令、浮窗提问和第二段原声回答。

`crates/model-api/src/speech/` 按模型的 `api` 处理鉴权、请求和响应格式。Harness 的 `transcription/segments.rs` 按协议上限切分录音，`transcription.rs` 在全部成功后合并结果。Linux Release 在隔离桌面用合成语音和虚拟麦克风实测 DeepSeek 官方 ASR，识别内容插入光标处，手动提交后主模型才收到文字。`transcription/stream.rs` 通过自备 WebSocket 服务处理增量结果，沿用原配置。虚拟麦克风与回环服务覆盖原声优先、整段和流式转写、取消、暂停、撤销、手动发送和回答。用户所用流式识别服务的质量、长停顿与超时仍需独立验收。

### 全双工外放回声消除

作为独立工作评估和实现声学回声消除算法。用实际播放的采样作为参考，处理输入输出设备的时钟漂移、延时变化和切换。保留同时说话的近端人声，不能用播放时静音麦克风来避免误打断。

先用可复现的纯回声、近端单讲、双讲和背景噪声样本做对照，再用 Windows 和 Linux 的真实扬声器、麦克风与耳机复测。记录音量、距离、设备处理开关、回声衰减、误打断率、插话漏检率、首字完整性、停播延迟和 CPU 占用。静音输出测试只验证并发录放。

### 语音唤醒与指令判断

Harness 只接入用户提供的[语音唤醒 API](../../docs/harness.md#语音唤醒)。监听随进程常驻，换窗口或任务时保持连接，收到关键词后才决定交给输入框、当前任务或待回答的问题。只配置唤醒接口时由用户发送，话轮服务可选。后续用真人说话、背景人声、媒体、播报回声和环境噪声测量误唤醒、漏识别及持续监听开销。测试断线恢复和手动接管时，核对没有重发旧音频或把回答提交给新任务。

[真人实测](manual-testing.md#真人实测通过)已确认语音唤醒和话轮结束判断均能正常工作。保留现有接口，暂缓调优。后续评估唤醒模型时，先让用户只填想说的唤醒词，再与手动补充大量词条的效果对比。记录配置所需的词条数、误唤醒、漏唤醒和响应延迟。单独评估话轮判断，检查思考停顿时是否过早截断、简短回答能否及时提交，以及说完到提交的延迟。

### 语音唤醒待命优化

只有待命音频经过 `voice/activity.rs`。它按 40 毫秒分帧，分频跟踪底噪，以连续两帧和帧内能量分布排除部分短促敲击。上传含候选起音前最多 320 毫秒和之后 800 毫秒的原音。长停顿后重新建立检测连接。话轮接口在同次录音的多次停顿之间复用 HTTP 连接，允许服务返回 `finished` 和 `directed_to_agent` 两项布尔值。已有只返回布尔值的服务仍只判断结束时间。

- `cargo test --release -p cyberhand-harness --lib measure_standby_gate -- --ignored --nocapture` 快进一小时的合成场景，在 Windows 的一次测试中纯静音、孤立脉冲为 0 字节，持续正弦背景上传 60,160 字节。计时仅涵盖本地过滤。实际网络、设备和推理开销需独立测量。
- `replay_wake_after_idle` 只连接回环接口。设置 `CYBERHAND_TEST_WAKE_URL`、`CYBERHAND_TEST_WAKE_WORD` 和 `CYBERHAND_TEST_WAKE_PCM`（16 kHz 单声道有符号 16 位小端裸 PCM 路径）。静音 60 秒后按真实速度重放。一次本地 Zipformer 实验中，合成的“你好赛博”两次都命中，到命中服务收到 1.60 秒音频。连续对照送完静音、整句和尾静音为 62.64 秒。计至命中和计至文件结束的窗口不同。
- 2026-12-22 用同一发布版和私有 PulseAudio 音源执行 [待命测试](../../tests/harness_standby.py)。按真实时钟连续静音 1800 秒只建连一次，发送 PCM 为 0 字节。Harness 进程 CPU 增量 8.69 秒，约占单核 0.48%，RSS 从 17.93 降至 14.00 MiB，线程数 6，文件描述符从 31 降至 30。随后两次合成音到回环端命中分别为 59.51、139.56 毫秒，到观察到编辑器聚焦且录音为 1475.15、153.61 毫秒。首次打开时有并发构建负载。第一次被判定为闲聊，未发给模型。第二次仅提交一段与话轮接口收到的内容完全相同的 28204 字节 WAV，两次均恢复监听。这里由回环端按顺序给出判断，只验证传输和处置。
- 后续以同一录音和相同截点核对更长时间的服务器消耗。覆盖远场、真人轻声、键盘声、播报回声、相互重叠的人声、网络延迟和设备中断。记录每小时误唤醒、漏识别、唤醒延迟分位值和总 CPU。合成片段不计入真人验收。

## 长期使用验收

通过外壳持续完成真实任务。例如从图片、录音或视频中提取待核对的信息，让多个子代理分别联网查证和检查文件，再由主模型跨应用整理报告。按任务核对来源、应用实际状态和交付文件，记录人工接手的原因。将可复现的失败缩减为不含私人数据的回归用例，修复后重跑原任务。

2026-12-22 在独立 Xvfb、IceWM 和 D-Bus 会话运行 [Harness 综合实测](../../tests/harness_live.py)。DeepSeek V4.1 Flash 读取合成图片与 Tk 窗口里的随机数字，两个子代理分别读取 CSV 和 IANA 公开网页，主模型提问后通过 AT-SPI 操作 GTK 表单，写出并展示报告。首轮完整核对时，文件和控件正确，最终回执却缺少子代理来源。修正来源汇总后 Chat 测试通过，16 次模型请求共 29.53 秒，包含本地协议转发和网络时间。回答由测试进程提供。日常使用、网关计费与真人选择准确性需分别评估。

同日发布版 Chat 复测使用 18 次请求，共 41.95 秒。选择 Blue，表格汇总 284，窗口编号 179074，图片编号 176501，表单与文件内容匹配，最终回执含 IANA 来源。

### 异常中断与恢复

`tests/agent.rs` 在两端验证了连接中途关闭、HTTP 401、Shell 退出码 7 和进程退出。模型流缺少结束确认时没有执行其中的写入。重试前后已确认的工具调用保持不变。独立的 Rust 宿主在写入文件后、整批回执落盘前退出，另一次在摘要覆盖活动记录且子代理已完成时退出。两次都用两个新 CLI 进程先后恢复，核对原始目标、文件和日志前缀，未重复写入或重复补记子代理。真实服务的远端副作用仍应向对应应用查证。

### 工具权限与不可信内容

Shell 默认开启，Shell 与 MCP 进程拥有当前用户的系统权限。`tests/agent.rs` 的 `resumed_parent_and_new_workers_use_only_the_current_shell_and_mcp_grants` 在两端使用独立工作区、真实 Shell 和本地 MCP 进程，连续恢复同一会话三次。主模型与新子代理分别核对工具列表、执行回执及磁盘写入。`--no-shell` 时已授权的 MCP 仍可用。关闭配置中的 Shell 并移除 MCP 后，重放旧调用均被拒绝。重新授权后，每个代理都需重新获取工具目录。防护方案留待评估，日常实测中避免无人监管地处理[不可信内容](#多模态输入)。

## 构建与分发

2026-12-22 在 Windows x64 和 Debian 13 上用 Clang 构建 x86-64 v1 发布版并合装到新的临时目录。对 CLI 和 Harness 分别检查系统导入、静态 JPEG、独立空 PATH 启动与别名，再用 `ch` 和 `chh` 核对合装版本。两个程序导出的两份 Skill 共 14 个文件，重复安装后逐字节匹配源码。检查七个 Cargo 包的文件清单及依赖图，桌面核心不依赖图形外壳、模型传输或 CLI。Windows 使用最低支持的 Rust 1.95 检查工作区与独立 C ABI 工程。

每次打标签时核对七个工作区包的版本、内部精确依赖和独立 C ABI 锁文件。各 CPU 档位构建、注册表发布、安装验证及 GitHub 下载资产以对应标签的 [Release 工作流](../../.github/workflows/release.yml) 结果为准。C ABI 按[独立打包说明](../../crates/computer-use-ffi/README.md)提供。

## 源码参考

已查阅以下本地参考版本，供设计时复核。参考项目不参与构建或运行。

- Pi（`f1b8aff`）的 `packages/agent/src/agent-loop.ts`、`packages/coding-agent/src/core/skills.ts`，关注工具循环与 Skill 加载。同目录的 `session-manager.ts` 和 `compaction/compaction.ts` 说明如何从最新摘要和保留记录重建模型上下文。
- Claude Agent ACP（`37be4f3`）的 `src/resumed-session.ts`，关注如何通过 Claude Agent SDK 区分压缩后的有效上下文和跨压缩边界的历史回放。
- FreeHand（`f0e2395`）的 `src/freehand/runtime/agent.py`、`src/freehand/attachments.py`、`src/freehand/mcp.py`，关注工具暴露、图片附件与 MCP。
- DeepSeek Harness（`d87fa15e`）的 `packages/web/web-deepseek-api/src/search.ts` 和 `fetch.ts`，对照 `packages/web/web-search-deepseek/src/provider.ts` 区分独立检索请求与模型内搜索。接口以 DeepSeek 开放平台《联网工具》《网页搜索》《网页抓取》为准。
- 同一版本的 `packages/experimental/speech-to-text-deepseek/src/` 中，`index.ts`、`audio.ts` 和 `request.ts` 分别展示识别服务选择、完整录音上传和取消处理。格式和限制以 DeepSeek 开放平台[语音识别指南](https://api-docs.deepseek.com/zh-cn/guides/asr/)为准。
- Codex（`3cf6869`）的 `codex-rs/core/src/mcp_tool_exposure.rs`，关注如何向模型提供 MCP 工具。
- agent-desktop（`a2a9967`）的 `crates/ffi/`，参考独立动态库、`include/agent_desktop.h`、`src/abi_version.rs`、`src/ffi_try.rs` 和 `src/screenshot/` 的版本校验、错误边界与缓冲区所有权。该版本构建 `cdylib` 和 `rlib`，后者供 Rust 使用。

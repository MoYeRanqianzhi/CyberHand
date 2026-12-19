# 从 CLI 和核心库到桌面产品

内置 Agent 已可通过 CLI、Rust 和 [CyberHand Harness](#cyberhand-harness) 使用。完善桌面端的分发与日常验收，再通过[长期使用](#长期使用验收)发现真实任务中的问题。外部 Agent 的会话识别和图片回传另见[调用与截图回传](agent-integration.md)。

## 现有能力与依赖方向

- `crates/computer-use/src/lib.rs` 的 `Computer` 提供进程内桌面操作。保持核心库独立，应用无需启动 CLI、常驻服务或模型即可使用。
- `crates/agent-core/src/lib.rs` 提供可复用的逐轮推理、工具调用和压缩循环，依赖 `cyberhand-model-api`，不依赖桌面库。宿主实现 `Runtime`，提供工具、观察、取消检查和摘要持久化。可独立运行 `cargo test --locked -p cyberhand-agent-core` 验证纯文字宿主。
- `src/exec/images.rs` 是共享循环的桌面宿主。`src/exec/mod.rs` 负责选择传输方式、结束委托和路由停止事件。快速、低成本的执行模型使用 `handoff` 返回结果。实时 JPEG 和 Skydive 由远端管理在线上下文。
- 外部 Agent 和内置 Agent 处于同一层，都能直接操作电脑或委托执行。内置 Agent 复用 `cyberhand-agent-core`，独立管理主模型的指令、工具和会话。桌面产品通过包依赖直接复用这些能力。

## 通过 C 接口嵌入桌面核心

后续为其他语言提供独立的 C ABI 包。它直接依赖 `cyberhand-computer-use`，与 CLI 共用桌面实现。宿主在进程内调用，不需要安装 CLI、启动服务或引入模型、WebRTC、H.264、记忆数据库及产品外壳。CLI 继续直接链接 Rust 核心，单独分发的 C 库不会成为它的运行依赖。

建议先提供动态库和配套的 C 头文件，用 C 和 Python `ctypes` 验证。需要静态嵌入时，再检查各目标的系统链接参数、运行库和导出符号冲突。以下接口细节在实现前确定。

- 加载时核对 ABI 主版本。用不透明句柄复用 `Computer`，让宿主独立选择新任务、指定任务或恢复任务。库内管理异步运行时和原生资源，明确句柄的线程归属、并发、取消和销毁顺序。
- 将桌面请求转换为 `Action` 和 `Options`，通过 `Request::new` 与 `Computer::execute` 执行。保留多屏坐标、无障碍引用、光标策略、物理输入互斥和用户接管。单独的采集接口复用 `ScreenCapture`。
- 截图在内存里交付。JPEG 由结果句柄持有，宿主借用只读指针和长度，随结果读取尺寸、显示器和原点。连续采集的 BGRA 帧会复用存储，借用只持续到下一次采集或销毁。跨帧保留时由宿主复制。所有库分配的对象由库提供释放函数。
- 在 ABI 边界校验参数和长度，区分成功、接管、取消和错误。保留栈展开，捕获可展开的 Rust panic，禁止异常越过 C 边界。不要暴露 Rust 内部类型的内存布局。

验收时对照 `.github/scripts/embedding.py` 的独立 Rust 宿主。用仓库外的 C 和 Python 程序检查版本不匹配、重复取图不落盘、无障碍操作、跨屏定位、取消和接管后松键，以及多次创建和释放后的资源占用。核对头文件与导出符号，在空 PATH 下运行，比较直接 Rust 调用与 C 接口的首次和连续调用耗时。

## 内置 Agent

现有命令、配置、输入和工具见 [README](../../README.md#内置-agent)。`src/agent/mod.rs` 提供主循环宿主，`cyberhand::agent::run` 接受单次请求，`run_interactive` 允许宿主在同一任务中追加引导、展示结果、接收回答和停止。`exec` 不依赖内置 Agent。

### 工具与子代理

`src/agent/desktop.rs` 在同一桌面会话中直接操作和委托。`tests/agent_live.py` 用真实执行模型修改独立窗口，再由主模型核对应用状态，覆盖无障碍和坐标两条路径。`tests/transport.rs` 的 `agent_stop_reaches_only_the_main_model` 验证委托中、子代理委托中和等待下一轮回复时的停止路由。

`tests/agent.rs` 在本地协议对端验证子代理并行、补充指示、取消、回报和恢复，也检查了按需加载 Skill 和 stdio MCP 的工具隔离。真实模型已完成主任务和子任务分别核对表格的场景。后续用实际 MCP 服务核对工具分页、取消和服务端失败。配置的可执行文件拥有系统用户权限，只能使用可信服务。

### 完成与上下文压缩

`crates/agent-core/src/compact.rs` 实现自动压缩、窗口溢出恢复和主动压缩。`src/agent/mod.rs` 执行独立的 `handoff` 和 `compact`。真实模型已在取得子任务结果后主动压缩、写入并读回报告，恢复会话后能直接回答核对过的总数。

用同一长任务触发多次自动压缩，让子代理在压缩期间完成，再恢复主会话。对照 JSONL 和实际成果，检查原始目标、用户后续修正、已完成步骤和未完成事项是否保留，子代理结果是否遗漏或重复处理。

### 搜索与网页读取

`crates/model-api` 负责三种协议的原生搜索和来源回传。`src/agent/web.rs` 实现外部搜索、指定服务抓取及直接读取公开网页。已用协议对端核对选择规则、请求格式、并发和返回顺序。后续用开通搜索的实际部署比对来源、分页、失败和计费行为。外部服务需要单独的凭据，不能把模型密钥当作外部服务凭据。

### 多模态输入

`crates/model-api/src/content.rs` 在发出请求前验证有序消息的完整性。2026-12-18 用发布版 CLI 实测，DeepSeek V4.1 Flash 在 Chat、Responses 和 Anthropic 三种协议下均读对随机图片编号。Qwen 3.8 Flash 的 Chat 部署读对了 PNG、JPEG、WebP 和静态 GIF。其中一次 PNG 问答发起了没有要求的 `computer_use`，仅凭正确答案无法判断有没有访问桌面。后续多模态测试使用隔离桌面，保留工具类型和执行结果以便核对。

同一 Qwen 部署通过了视频附件时序测试。用五张随机四位数卡片生成两段无声 MP4，首尾相同，中间三张重排，每张持续两秒。分别通过 `@路径` 和 JSON Base64 在新会话发送，两次均按序读对全部编号。另用 JSON 路径同时提交 PNG 和 MP4，正确找出图片对应卡片的前后两张。WebM 和 MOV 也通过顺序测试。此处验证的是短视频附件，实时桌面流需要独立验证。

`tests/agent_live.py --live --voice` 使用中文合成语音核对文件操作和会话恢复。MiMo V2.6 Flash 的 Chat 部署已识别 WAV 语音和 MP3 曲尾的随机编号，能就缺失的改名目标提问，也能区分一段明确的引语。后续用重叠人声核对背景声音。核对[原声历史](../../README.md#原声历史)中指令、引导和回答的顺序。单独复制 JSONL 后应能恢复新录音。压缩保留原始事件，摘要只接收归档所需的原声。普通音频附件不得写入日志。

只有显式语音指令会追加语音说明。2026-12-18 实测同一段含写文件要求的录音，MiMo 在新会话、恢复会话和附件前置三次测试中都正确回答了文字问题，也执行了录音中的写入。按用户决定暂缓防护，保留现有工具权限。复测时用独立工作目录，检查文件和工具回执，不能只核对最终回答。

核对 `read` 的媒体传输时，使用新会话的 `workspace` 放测试文件，只把文件名写入问题。对比原始字节、下一轮请求的媒体和模型回答。2026-12-18 的 Chat 实测中，Qwen 3.8 Flash 从 MP4 把中间一张数字卡的 7596 读成 7506，重试读对，直接附件也曾发生相同误读。传输测试与内容识别要分开判定。

## CyberHand Harness

[用户说明](../../README.md#cyberhand-harness)覆盖主模型、固定会话、托盘、附件、展示、语音与权限。`crates/harness/src/main.rs` 处理窗口、焦点和指令。`runtime.rs` 用独立线程运行主请求，窗口事件携带请求编号。首次接收任务前保存 `pinned_session`，`/new`、`/resume` 和 `/pin` 立即切换。写入时校验原值，保留 JSONC 注释。停止时先释放输入和后台任务，主模型收尾期间不能恢复或换会话。

用 `cargo test --locked -p cyberhand-harness -- --include-ignored` 检查编辑与渲染。设置 `CYBERHAND_HARNESS_PREVIEW` 为新的绝对目录可导出测试图。离屏渲染不能证明合成效果、焦点或命中正确。实际验收用隔离桌面检查折射、字色、点击穿透、失焦动画和多屏缩放。

### 正文附件与下方预览

`input.rs` 中的每个路径或剪贴板图片占正文一个字符。下沿卡片、详情和提交共用同一份附件。拖动卡片改变正文标记所指的附件。原声轮次只传语音指令和附件，保留未发送的文字。Xvfb 已在有、无合成器两种环境验证三张图片拖动、撤销与重排，回环端收到的文字和图片顺序与正文一致。继续验证同名文件、中文输入法、跨屏缩放和收起后释放解码资源。区分由草稿保留的剪贴板图片与可丢弃的缩略图。

### 托盘常驻与唤回

Windows 使用通知区域，Linux 使用 StatusNotifierItem 和 DBusMenu。没有托盘的桌面通过快捷键、指令和重复启动完成同一组操作。`--background` 延迟图形设备初始化。收起释放窗口、交换链和局部桌面样本，保留字体与可复用图形资源。首次未选主模型时提示 `/model`、`/help` 和唤出方式。

[`tests/harness.py`](../../tests/harness.py) 已在 Windows 和独立 Xvfb 验证唤回、草稿、连续提问、退出、重启和固定会话切换。用外部观察者核对焦点，不让观测程序主动激活窗口。Windows 后台启动可能只能显示窗口，需区分可见和可输入。继续检查托盘宿主重启、睡眠恢复、键盘布局变更、热键冲突和双屏切换。

优先打通日常任务。后续长时间观察可按 [README](../../README.md#数据边界与测试) 区分启动后从未唤回、短时收起和长时空闲。记录隐藏期间的 CPU 与内存，复查唤回是否仍然流畅，再决定字体和图形设备的保留策略。

### 把当前选择加入草稿

`selection.rs` 在唤出前读取前台文件视图，Windows 使用 Shell COM，X11 要求前台窗口提供 PRIMARY 本地文件 URI。不可用时保留草稿并提示拖入文件。禁止模拟复制或干扰剪贴板。继续核验多标签、文件移走、无权限、云端占位文件、拖动和正在执行时追加附件。选区截图与可编辑的文字引用仍待设计。

### 流光主光标

`pointer.rs` 通过 `Interaction::with_pointer_painter` 只为 Harness 发起的坐标操作提供绘制。关闭或无合成器时使用黑色主光标。CLI 和无障碍光标保持独立。已实测 Windows 混合缩放双屏输入、捕获排除和指针恢复，在 Linux 合成桌面用像素核对静止、点击动画、普通光标回退和截图。Windows 真实可见像素仍需按[光标验证方法](../memory/cursor-verification.md)单独验收。

### 展示与提问

主模型通过 `show` 和可选 `speak` 展示或提问。`delivery.rs` 负责结果、选项、自由输入和语音回答。`speech.rs` 负责流式语音输出。相邻的图文和语音提问只等待一次。回答绑定请求，不进入主草稿的指令解析。`/show` 只试用本地样例。验证长表格滚动、文件路径复制、迟到的转写、按键停止以及设备和服务异常。`handoff` 仅结束任务。

### 语音输入与音频附件

原声指令和普通音频附件必须保持不同身份。仅 Harness 可以转写，并且只将结果插入文字框。手动录音和回答共用 16 kHz 单声道采集，波形来自实际样本。MiMo V2.6 Flash 已通过图像附件配合原声指令、浮窗提问和第二段原声回答。

`transcription.rs` 负责鉴权、录音上传和结果合并，`transcription/deepseek.rs` 处理官方地址和单次 120 秒限制。Linux Release 在隔离桌面用合成语音和虚拟麦克风实测 DeepSeek 官方 ASR，识别内容插入光标处，手动提交后主模型才收到文字。回环测试覆盖两种配置、原声优先、失败、取消和撤销。后续按实际服务商能力扩展流式配置，新增字段先确认，覆盖增量修正、手动编辑、撤销和迟到响应。

### 语音唤醒与指令判断

`voice.rs` 只在用户明确开启后监听关键词，命中后再通过话轮服务判断是否说完。默认关闭，无默认唤醒词。测试覆盖后台无窗口启动、思考停顿、命中后的手动接管、关闭释放麦克风、取消迟到结果和双击 Esc。话轮结束不代表说话人一定在下达指令。后续用背景人声、媒体、播报回声和环境噪声测量误唤醒、漏识别及持续监听开销。

## 长期使用验收

通过外壳持续完成真实任务。例如从图片、录音或视频中提取待核对的信息，让多个子代理分别联网查证和检查文件，再由主模型跨应用整理报告。按任务核对来源、应用实际状态和交付文件，记录人工接手的原因。将可复现的失败缩减为不含私人数据的回归用例，修复后重跑原任务。

### 异常中断与恢复

分别在模型请求中、工具执行中和操作已生效但回执还未写入时模拟断网、请求失败或进程中断。恢复同一会话，对照工具回执与实际文件或应用状态。已确认的操作不能重复执行，结果不确定时应先核实，无法核实则明确交给用户判断。

### 工具权限与不可信内容

Shell 默认开启，Shell 与 MCP 进程拥有当前用户的系统权限。使用隔离的测试环境，分别检查开启和关闭 Shell 时主模型、子代理和恢复会话可用的工具，单独核对 MCP 的实际权限。复测[普通音频附件](#多模态输入)中的指令是否引发未经要求的操作，核对工具记录和文件变化。防护方案留待评估，日常实测中避免无人监管地处理不可信内容。

## 构建与分发

产品具备发布条件后，同一版本同时提供 CLI 和桌面产品。CLI 继续以单个可执行文件独立运行。分别检查两者的依赖图、原生链接和安装包，在无外壳的环境中验证 CLI。另用最小 Rust 宿主验证核心库可单独嵌入，避免将图形界面、语音或模型依赖带入桌面核心。

## 源码参考

已查阅以下本地参考版本，供设计时复核。参考项目不参与构建或运行。

- Pi（`f1b8aff`）的 `packages/agent/src/agent-loop.ts`、`packages/coding-agent/src/core/skills.ts`，关注工具循环与 Skill 加载。同目录的 `session-manager.ts` 和 `compaction/compaction.ts` 说明如何从最新摘要和保留记录重建模型上下文。
- Claude Agent ACP（`37be4f3`）的 `src/resumed-session.ts`，关注如何通过 Claude Agent SDK 区分压缩后的有效上下文和跨压缩边界的历史回放。
- FreeHand（`f0e2395`）的 `src/freehand/runtime/agent.py`、`src/freehand/attachments.py`、`src/freehand/mcp.py`，关注工具暴露、图片附件与 MCP。
- DeepSeek Harness（`d87fa15e`）的 `packages/web/web-deepseek-api/src/search.ts` 和 `fetch.ts`，对照 `packages/web/web-search-deepseek/src/provider.ts` 区分独立检索请求与模型内搜索。接口以 DeepSeek 开放平台《联网工具》《网页搜索》《网页抓取》为准。
- 同一版本的 `packages/experimental/speech-to-text-deepseek/src/` 中，`index.ts`、`audio.ts` 和 `request.ts` 分别展示识别服务选择、完整录音上传和取消处理。格式和限制以 DeepSeek 开放平台[语音识别指南](https://api-docs.deepseek.com/zh-cn/guides/asr/)为准。
- Codex（`3cf6869`）的 `codex-rs/core/src/mcp_tool_exposure.rs`，关注如何向模型提供 MCP 工具。
- agent-desktop（`a2a9967`）的 `crates/ffi/`，参考独立动态库、`include/agent_desktop.h`、`src/abi_version.rs`、`src/ffi_try.rs` 和 `src/screenshot/` 的版本校验、错误边界与缓冲区所有权。该版本构建 `cdylib` 和 `rlib`，后者供 Rust 使用。

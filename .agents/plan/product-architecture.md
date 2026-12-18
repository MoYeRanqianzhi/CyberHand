# 从 CLI 和核心库到桌面产品

当前优先打磨供其他 Agent 调用的轻量 CLI，以及可以独立嵌入的高性能桌面核心库。内置 Agent 已可通过 CLI 和 Rust 调用，C 接口和桌面外壳仍处于规划阶段。外部 Agent 的会话识别和图片回传另见[调用与截图回传](agent-integration.md)。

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

现有命令、配置、输入和工具见 [README](../../README.md#内置-agent)。`src/agent/mod.rs` 提供主循环宿主，`src/agent_input.rs` 只在 CLI 边界展开路径。后续集成外壳直接调用 `cyberhand::agent::run`。现有 `exec` 不依赖内置 Agent。

### 工具与子代理

`src/agent/desktop.rs` 在同一桌面会话中直接操作和委托。`tests/agent_live.py` 用真实执行模型修改独立窗口，再由主模型核对应用状态，覆盖无障碍和坐标两条路径。`tests/transport.rs` 的 `agent_stop_reaches_only_the_main_model` 验证委托中、子代理委托中和等待下一轮回复时的停止路由。

`tests/agent.rs` 在本地协议对端验证子代理并行、补充指示、取消、回报和恢复，也检查了按需加载 Skill 和 stdio MCP 的工具隔离。真实模型已完成主任务和子任务分别核对表格的场景。后续用实际 MCP 服务核对工具分页、取消和服务端失败。配置的可执行文件拥有系统用户权限，只能使用可信服务。

### 完成与上下文压缩

`crates/agent-core/src/compact.rs` 实现自动压缩、窗口溢出恢复和主动压缩。`src/agent/mod.rs` 执行独立的 `handoff` 和 `compact`。真实模型已在取得子任务结果后主动压缩、写入并读回报告，恢复会话后能直接回答核对过的总数。后续验证长任务中子代理在自动压缩期间才完成的情况，关注中途退出和未确认的操作。

### 搜索与网页读取

`crates/model-api` 负责三种协议的原生搜索和来源回传。`src/agent/web.rs` 实现外部搜索、指定服务抓取及直接读取公开网页。已用协议对端核对选择规则、请求格式、并发和返回顺序。后续用开通搜索的实际部署比对来源、分页、失败和计费行为。外部服务需要单独的凭据，不能把模型密钥当作外部服务凭据。

### 多模态输入

`crates/model-api/src/content.rs` 在发出请求前验证有序消息的完整性。2026-12-18 用发布版 CLI 实测，DeepSeek V4.1 Flash 在 Chat、Responses 和 Anthropic 三种协议下均读对随机图片编号。Qwen 3.8 Flash 的 Chat 部署读对了 PNG、JPEG、WebP 和静态 GIF。其中一次 PNG 问答发起了没有要求的 `computer_use`，仅凭正确答案无法判断有没有访问桌面。后续多模态测试使用隔离桌面，保留工具类型和执行结果以便核对。

同一 Qwen 部署通过了视频附件时序测试。用五张随机四位数卡片生成两段无声 MP4，首尾相同，中间三张重排，每张持续两秒。分别通过 `@路径` 和 JSON Base64 在新会话发送，两次均按序读对全部编号。另用 JSON 路径同时提交 PNG 和 MP4，正确找出图片对应卡片的前后两张。WebM 和 MOV 也通过顺序测试。此处验证的是短视频附件，实时桌面流需要独立验证。

`tests/agent_live.py --live --voice` 使用中文合成语音核对文件操作和会话恢复。MiMo V2.6 Flash 的 Chat 部署已识别 WAV 语音和 MP3 曲尾的随机编号，能就缺失的改名目标提问，也能区分一段明确的引语。后续用重叠人声核对背景声音。全程检查媒体不进入会话日志和摘要请求。

只有显式语音指令会追加语音说明。2026-12-18 实测同一段含写文件要求的录音，MiMo 在新会话、恢复会话和附件前置三次测试中都正确回答了文字问题，也执行了录音中的写入。按用户决定暂缓防护，保留现有工具权限。复测时用独立工作目录，检查文件和工具回执，不能只核对最终回答。

核对 `read` 的媒体传输时，使用新会话的 `workspace` 放测试文件，只把文件名写入问题。对比原始字节、下一轮请求的媒体和模型回答。2026-12-18 的 Chat 实测中，Qwen 3.8 Flash 从 MP4 把中间一张数字卡的 7596 读成 7506，重试读对，直接附件也曾发生相同误读。传输测试与内容识别要分开判定。

## 产品外壳

桌面产品与 CLI 共用 `~/.cyberhand/`（或 `CYBERHAND_HOME`）内的 `config.json`、`models.json` 和可选的 `auth.json`。预留同目录的 `app.json` 给桌面产品独有的偏好。由外壳单独读取，支持与内核相同的 JSONC 语法。内核和 CLI 不创建、不解析该文件。不要在其中重复保存共享设置。

外壳单独成包，提供浮动输入框、粘贴图片、麦克风录音和可选的语音自动唤醒。通过外壳运行时再提供 TTS 等工具。语音输入和自动唤醒可分开使用，关闭唤醒后不保留唤醒监听。分别测量各状态下的空闲资源占用。

语音转文字退避仅由外壳提供。目标模型支持音频时直接提交音频。如果不支持，外壳可先调用语音识别服务，将音频替换为转写文本，保留其他内容的顺序，再向 Agent 提交整条消息。转写失败时向用户报告，不提交残缺消息。验证两条路径都只向目标会话写入一次有效输入。

## 构建与分发

产品具备发布条件后，同一版本同时提供 CLI 和桌面产品。CLI 继续以单个可执行文件独立运行。分别检查两者的依赖图、原生链接和安装包，在无外壳的环境中验证 CLI。另用最小 Rust 宿主验证核心库可单独嵌入，避免将图形界面、语音或模型依赖带入桌面核心。

## 源码参考

已查阅以下本地参考版本，供设计时复核。参考项目不参与构建或运行。

- Pi（`f1b8aff`）的 `packages/agent/src/agent-loop.ts`、`packages/coding-agent/src/core/skills.ts`，关注工具循环与 Skill 加载。同目录的 `session-manager.ts` 和 `compaction/compaction.ts` 说明如何从最新摘要和保留记录重建模型上下文。
- Claude Agent ACP（`37be4f3`）的 `src/resumed-session.ts`，关注如何通过 Claude Agent SDK 区分压缩后的有效上下文和跨压缩边界的历史回放。
- FreeHand（`f0e2395`）的 `src/freehand/runtime/agent.py`、`src/freehand/attachments.py`、`src/freehand/mcp.py`，关注工具暴露、图片附件与 MCP。
- DeepSeek Harness（`d87fa15e`）的 `packages/web/web-deepseek-api/src/search.ts` 和 `fetch.ts`，对照 `packages/web/web-search-deepseek/src/provider.ts` 区分独立检索请求与模型内搜索。接口以 DeepSeek 开放平台《联网工具》《网页搜索》《网页抓取》为准。
- Codex（`3cf6869`）的 `codex-rs/core/src/mcp_tool_exposure.rs`，关注如何向模型提供 MCP 工具。
- agent-desktop（`a2a9967`）的 `crates/ffi/`，参考独立动态库、`include/agent_desktop.h`、`src/abi_version.rs`、`src/ffi_try.rs` 和 `src/screenshot/` 的版本校验、错误边界与缓冲区所有权。该版本构建 `cdylib` 和 `rlib`，后者供 Rust 使用。

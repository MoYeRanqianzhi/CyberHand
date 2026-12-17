# 从 CLI 和核心库到桌面产品

当前优先打磨供其他 Agent 调用的轻量 CLI，以及可以独立嵌入的高性能桌面核心库。C 接口、内置 Agent 和桌面外壳仍处于规划阶段。外部 Agent 的会话识别和图片回传另见[调用与截图回传](agent-integration.md)。

## 现有能力与依赖方向

- `crates/computer-use/src/lib.rs` 的 `Computer` 提供进程内桌面操作。保持核心库独立，应用无需启动 CLI、常驻服务或模型即可使用。
- `crates/agent-core/src/lib.rs` 提供可复用的逐轮推理、工具调用和压缩循环，依赖 `cyberhand-model-api`，不依赖桌面库。宿主实现 `Runtime`，提供工具、观察、取消检查和摘要持久化。可独立运行 `cargo test --locked -p cyberhand-agent-core` 验证纯文字宿主。
- `src/exec/images.rs` 是共享循环的桌面宿主。`src/exec/mod.rs` 负责选择传输方式、结束委托和路由停止事件。快速、低成本的执行模型使用 `handoff` 返回结果。实时 JPEG 和 Skydive 由远端管理在线上下文。
- 外部 Agent 和未来的内置 Agent 处于同一层，都能直接操作电脑或委托执行。内置 Agent 复用 `cyberhand-agent-core`，独立管理主模型的指令、工具和会话。桌面产品通过包依赖直接复用这些能力。

## 通过 C 接口嵌入桌面核心

后续为其他语言提供独立的 C ABI 包。它直接依赖 `cyberhand-computer-use`，与 CLI 共用桌面实现。宿主在进程内调用，不需要安装 CLI、启动服务或引入模型、WebRTC、H.264、记忆数据库及产品外壳。CLI 继续直接链接 Rust 核心，单独分发的 C 库不会成为它的运行依赖。

建议先提供动态库和配套的 C 头文件，用 C 和 Python `ctypes` 验证。需要静态嵌入时，再检查各目标的系统链接参数、运行库和导出符号冲突。以下接口细节在实现前确定。

- 加载时核对 ABI 主版本。用不透明句柄复用 `Computer`，让宿主独立选择新任务、指定任务或恢复任务。库内管理异步运行时和原生资源，明确句柄的线程归属、并发、取消和销毁顺序。
- 将桌面请求转换为 `Action` 和 `Options`，通过 `Request::new` 与 `Computer::execute` 执行。保留多屏坐标、无障碍引用、光标策略、物理输入互斥和用户接管。单独的采集接口复用 `ScreenCapture`。
- 截图在内存里交付。JPEG 由结果句柄持有，宿主借用只读指针和长度，随结果读取尺寸、显示器和原点。连续采集的 BGRA 帧会复用存储，借用只持续到下一次采集或销毁。跨帧保留时由宿主复制。所有库分配的对象由库提供释放函数。
- 在 ABI 边界校验参数和长度，区分成功、接管、取消和错误。保留栈展开，捕获可展开的 Rust panic，禁止异常越过 C 边界。不要暴露 Rust 内部类型的内存布局。

验收时对照 `.github/scripts/embedding.py` 的独立 Rust 宿主。用仓库外的 C 和 Python 程序检查版本不匹配、重复取图不落盘、无障碍操作、跨屏定位、取消和接管后松键，以及多次创建和释放后的资源占用。核对头文件与导出符号，在空 PATH 下运行，比较直接 Rust 调用与 C 接口的首次和连续调用耗时。

## 内置 Agent

默认由强模型负责理解目标、规划、选择工具和检查结果。参考 Pi 与 FreeHand 的极简工具设计，支持 MCP 和 Skill。`agent` 命令和同名源码模块专门留给内置 Agent。`run` 留给脚本或预编排操作。

内置 Agent 直接操作电脑或委托执行时，用户停止事件都只交给主模型。直接操作读取 `reason: user_stop`，委托执行使用 `exec::StopRecipient::MainAgent`。主模型收到停止信息后应告知用户，丢弃本轮未发送的操作，等待用户明确允许后再开始新一轮。不要以停止前的观察自动重放最后一个动作。

当前桌面任务只有一条执行时间线，一个 UUID 对应一份追加式 JSONL。压缩边界可以直接引用文件内的字节偏移。内置 Agent 若引入分支或并行子任务，需单独设计主会话和子任务之间的关联。恢复对话时可以选择历史分支，已送达桌面的操作无法随分支切换而撤销。

桌面工具的数量和参数尚未确定。用相同任务比较两种候选方案。

1. 一个类似 FreeHand 的工具，按操作类型执行 `use` 或 `exec`。
2. 两个工具，分别提供直接操作和自然语言委托。

比较直接操作、整段委托、委托结束后继续同一任务、用户接管和取消。检查工具选择错误、额外轮次、上下文占用及端到端耗时。验证能按需使用 MCP 工具和 Skill，并检查扩展工具与内置工具的命名冲突、权限和取消行为。基本工具清单与扩展加载方式仍待设计。

## 产品外壳

桌面产品与 CLI 共用 `~/.cyberhand/`（或 `CYBERHAND_HOME`）内的 `config.json`、`models.json` 和可选的 `auth.json`。预留同目录的 `app.json` 给桌面产品独有的偏好。由外壳单独读取，支持与内核相同的 JSONC 语法。内核和 CLI 不创建、不解析该文件。不要在其中重复保存共享设置。

外壳单独成包，提供浮动输入框，支持文字、粘贴图片等多模态输入和语音输入。语音自动唤醒可选。通过外壳运行时再提供 TTS 等工具。验证粘贴图片随当前消息进入正确会话，语音输入和自动唤醒可分开使用，关闭唤醒后不保留唤醒监听。分别测量各状态下的空闲资源占用。

## 构建与分发

产品具备发布条件后，同一版本同时提供 CLI 和桌面产品。CLI 继续以单个可执行文件独立运行。分别检查两者的依赖图、原生链接和安装包，在无外壳的环境中验证 CLI。另用最小 Rust 宿主验证核心库可单独嵌入，避免将图形界面、语音或模型依赖带入桌面核心。

## 源码参考

已查阅以下本地参考版本，供设计时复核。参考项目不参与构建或运行。

- Pi（`f1b8aff`）的 `packages/agent/src/agent-loop.ts`、`packages/coding-agent/src/core/skills.ts`，关注工具循环与 Skill 加载。同目录的 `session-manager.ts` 和 `compaction/compaction.ts` 说明如何从最新摘要和保留记录重建模型上下文。
- Claude Agent ACP（`37be4f3`）的 `src/resumed-session.ts`，关注如何通过 Claude Agent SDK 区分压缩后的有效上下文和跨压缩边界的历史回放。
- FreeHand（`f0e2395`）的 `src/freehand/runtime/agent.py`、`src/freehand/attachments.py`、`src/freehand/mcp.py`，关注工具暴露、图片附件与 MCP。
- Codex（`3cf6869`）的 `codex-rs/core/src/mcp_tool_exposure.rs`，关注如何向模型提供 MCP 工具。
- agent-desktop（`a2a9967`）的 `crates/ffi/`，参考独立动态库、`include/agent_desktop.h`、`src/abi_version.rs`、`src/ffi_try.rs` 和 `src/screenshot/` 的版本校验、错误边界与缓冲区所有权。该版本构建 `cdylib` 和 `rlib`，后者供 Rust 使用。

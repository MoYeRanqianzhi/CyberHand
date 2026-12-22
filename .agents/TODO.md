# 待办

先看[功能实测表](plan/manual-testing.md)，区分真人已通过、已发现问题、改动后待复测和暂无真人实测记录的场景。

## CyberHand Harness 实机验收

- [ ] [严重：双击 Esc 停止后系统光标偶发持续透明](plan/manual-testing.md#实测发现的问题)。先处理实际指针不可见的问题，单独核对停止和光标恢复。
- [ ] [停止后及时显示“继续”按钮](plan/manual-testing.md#实测发现的问题)。应能直接继续原任务，无需重新打开浮窗。
- [ ] [评估运行中浮窗收起后的关闭入口](plan/manual-testing.md#实测发现的问题)。保留快捷键建议，区分关闭浮窗和停止任务。
- [ ] [高优先级：补齐 Harness 命令行控制与 skill](plan/product-architecture.md#常驻进程的命令行控制)。让外部 Agent 能直接重载配置、查询生效状态，不必展开输入框或点击托盘。
- [ ] [附件与下方预览](plan/product-architecture.md#正文附件与下方预览)。在真实应用核对中文输入法、跨屏缩放及大图收起后的资源释放。
- [ ] [常驻与唤回](plan/product-architecture.md#托盘常驻与唤回)。实测托盘宿主重启、睡眠恢复和键盘布局变化。
- [ ] [流光主光标](plan/product-architecture.md#流光主光标)。在 Windows 单独核验用户可见的箭头和标签像素，区分系统捕获排除与实际屏幕显示。
- [ ] [选区与附件](plan/product-architecture.md#把当前选择加入草稿)。核对不同文件管理器、云端占位文件和访问受限文件，完善选区截图与文字引用的交互设计。
- [ ] [流式语音转写](plan/product-architecture.md#语音输入与音频附件)。接入支持流式返回的服务商时，先确认新增配置，再实现增量插入、修正和撤销。
- [ ] [唤醒与指令判断](plan/product-architecture.md#语音唤醒与指令判断)。区分指令、闲聊、播报与噪声，测量误唤醒、漏识别和持续监听开销。
- [ ] [简化唤醒词配置，评估语音唤醒与话轮结束模型](plan/product-architecture.md#语音唤醒与指令判断)。后续重点减少需要手填的词条，保留现有 API，暂缓调优。AudioJev 是待评估候选。

## CyberHand Harness 可用后的 Agent 长期实测

- [ ] [用日常任务做综合验收](plan/product-architecture.md#长期使用验收)。覆盖联网调研、文件处理、跨应用操作、多模态分析和多子代理协作，按实际失败补回归测试并修复。
- [ ] [验证长任务可靠性](plan/product-architecture.md#完成与上下文压缩)。多次自动压缩后恢复会话，检查任务目标、进度和压缩期间送达的子代理报告。
- [ ] [连接实际 MCP 服务](plan/product-architecture.md#工具与子代理)。核对工具分页、取消和服务端失败。
- [ ] [验证实际搜索与网页读取服务](plan/product-architecture.md#搜索与网页读取)。核对原生搜索、外部搜索和 WebFetch 的来源、失败、请求次数及计费。
- [ ] [验证异常中断与恢复](plan/product-architecture.md#异常中断与恢复)。覆盖断网、模型请求失败、进程退出和操作已执行但回执丢失，检查恢复后有无重复操作。
- [ ] [核对工具权限与不可信内容](plan/product-architecture.md#工具权限与不可信内容)。检查 Shell、MCP 和子代理权限，复测普通音频附件中的指令被误执行的情况。
- [ ] [验证重叠人声](plan/product-architecture.md#多模态输入)。检查模型能否区分发话人和同时出现的背景声音。

## 桌面操作实机验收

- [ ] [Wayland 多屏评审与验收](plan/wayland-review.md)。核对门户授权复用、指针离屏、重叠选屏、PipeWire 初始化和独立 Sway 测试。
- [ ] [核对实体键盘双击 Esc 的时间边界](plan/computer-use.md#实体键盘停止快捷键)。防误停已通过真人实测，另行记录两次按下间隔刚超过 400 毫秒时的操作回执。
- [ ] [验收 Windows 混合 DPI 和负原点](plan/computer-use.md#windows-混合-dpi-和负原点)。在无遮挡双屏上核对副屏输入、跨屏窗口、光标热点和实际像素。

## 后续集成和分发

- [ ] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留任何 Agent 都能使用的通用接口。
- [ ] [先用少量 Agent 验证可选的会话传图](plan/agent-integration.md#首批验证)。建议从 Codex、Pi 开始，分别验证会话识别、恢复和当前轮读图。
- [ ] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。包括 Claude Code、dsh、OpenCode、Gemini CLI 等，按实测能力补齐支持。
- [ ] [通过 C 接口嵌入桌面核心](plan/product-architecture.md#通过-c-接口嵌入桌面核心)。独立分发 C 头文件和库，用 C、Python 验证进程内操作、内存取图、资源释放和用户接管。
- [ ] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。保持 CLI 单文件独立可用，确认嵌入方无需引入外壳依赖。

## 后续性能调优

- [ ] [在本地过滤非语音片段](plan/product-architecture.md#语音唤醒待命优化)。持续监听，用轻量算法跳过部分底噪和非语音干扰，降低上传流量和唤醒模型的推理负载，保留轻声、远场人声和唤醒词首尾。
- [ ] [长时间静音后唤醒](plan/product-architecture.md#语音唤醒待命优化)。避免空闲超时反复重连，验证恢复时第一声就能唤醒，长停顿两侧的声音不会拼成唤醒词。
- [ ] [降低语音常驻开销](plan/product-architecture.md#语音唤醒待命优化)。减少音频帧的复制、分配和重复建连，对照过滤前后的客户端占用、传输量、服务端推理耗时和唤醒表现。
- [ ] [长期驻留开销](plan/product-architecture.md#托盘常驻与唤回)。日常使用稳定后，再根据长时间观测决定是否回收字体和图形设备，兼顾唤回延迟。

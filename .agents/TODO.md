# 待办

## 当前主线

- [ ] [开发 CyberHand Harness](plan/product-architecture.md#cyberhand-harness)。独立打包，支持半透明浮动输入框、图片和文件、无窗口语音输入与可选唤醒。验证焦点恢复和空闲开销。
- [ ] [正文附件与下方预览](plan/product-architecture.md#正文附件与下方预览)。接入主模型时按正文顺序提交文字与原始附件。补齐粘贴、拖动重排、中文输入法与跨屏缩放实测，验证收起时释放图片资源。
- [ ] [常驻与唤回](plan/product-architecture.md#托盘常驻与唤回)。补齐首次运行提示，实测桌面面板重启、睡眠恢复、键盘布局变化与长时间驻留开销。托盘操作始终由输入框指令完整覆盖。
- [ ] [Harness 流光主光标](plan/product-architecture.md#流光主光标)。确认窗口内预览后接入坐标操作，验证热点、标签、截图隐藏、低占用和普通光标回退。
- [ ] [把当前选择加入草稿](plan/product-architecture.md#把当前选择加入草稿)。在文件管理器选中一个或多个文件后，用快捷键直接附加。统一处理拖放、粘贴、移除和提交前确认，补齐选区截图与引用选中文字的交互。
- [ ] [接入主模型的展示与提问工具](plan/product-architecture.md#展示与提问)。用 `speak` 和 `show` 交付成果或提问，验证预设选项、“其他”自由输入、语音回答、会话隔离和停止。
- [ ] [接入 Harness 录音、原声指令和可选转写服务](plan/product-architecture.md#语音输入与音频附件)。用实际录音的振幅和峰值驱动两处声波。接入 Agent，覆盖语音和附件同轮提交、语音回答、取消与迟到结果。转写只插入普通文字，用户主动发送。音频附件不转写。
- [ ] [扩展转写服务与流式插入](plan/product-architecture.md#语音输入与音频附件)。按服务商能力决定整段或增量返回。先确认新增配置，再实现光标处的流式插入、修正和撤销。
- [ ] [可选语音唤醒和指令判断](plan/product-architecture.md#语音唤醒与指令判断)。区分用户指令、闲聊、媒体播放与噪声，测试误触发、漏识别及关闭后的麦克风释放。

## CyberHand Harness 可用后的 Agent 长期实测

- [ ] [用日常任务做综合验收](plan/product-architecture.md#长期使用验收)。覆盖联网调研、文件处理、跨应用操作、多模态分析和多子代理协作，按实际失败补回归测试并修复。
- [ ] [验证长任务可靠性](plan/product-architecture.md#完成与上下文压缩)。多次自动压缩后恢复会话，检查任务目标、进度和压缩期间送达的子代理报告。
- [ ] [连接实际 MCP 服务](plan/product-architecture.md#工具与子代理)。核对工具分页、取消和服务端失败。
- [ ] [验证实际搜索与网页读取服务](plan/product-architecture.md#搜索与网页读取)。核对原生搜索、外部搜索和 WebFetch 的来源、失败、请求次数及计费。
- [ ] [验证异常中断与恢复](plan/product-architecture.md#异常中断与恢复)。覆盖断网、模型请求失败、进程退出和操作已执行但回执丢失，检查恢复后有无重复操作。
- [ ] [核对工具权限与不可信内容](plan/product-architecture.md#工具权限与不可信内容)。检查 Shell、MCP 和子代理权限，复测普通音频附件中的指令被误执行的情况。
- [ ] [验证重叠人声](plan/product-architecture.md#多模态输入)。检查模型能否区分发话人和同时出现的背景声音。

## 桌面操作实机验收

- [ ] [验收实体键盘慢按 Esc](plan/computer-use.md#实体键盘停止快捷键)。在实际操作中核对超过 400 毫秒的两次按下不会触发停止。
- [ ] [验收 Windows 混合 DPI 和负原点](plan/computer-use.md#windows-混合-dpi-和负原点)。在无遮挡双屏上核对副屏输入、跨屏窗口、光标热点和实际像素。

## 后续集成和分发

- [ ] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留任何 Agent 都能使用的通用接口。
- [ ] [先用少量 Agent 验证可选的会话传图](plan/agent-integration.md#首批验证)。建议从 Codex、Pi 开始，分别验证会话识别、恢复和当前轮读图。
- [ ] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。包括 Claude Code、dsh、OpenCode、Gemini CLI 等，按实测能力补齐支持。
- [ ] [通过 C 接口嵌入桌面核心](plan/product-architecture.md#通过-c-接口嵌入桌面核心)。独立分发 C 头文件和库，用 C、Python 验证进程内操作、内存取图、资源释放和用户接管。
- [ ] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。保持 CLI 单文件独立可用，确认嵌入方无需引入外壳依赖。

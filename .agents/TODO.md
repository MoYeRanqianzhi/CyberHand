# 待办

## 当前主线

- [ ] [验收实体键盘慢按 Esc](plan/computer-use.md#实体键盘停止快捷键)。在实际操作中核对超过 400 毫秒的两次按下不会触发停止。
- [ ] [验收 Windows 混合 DPI 和负原点](plan/computer-use.md#windows-混合-dpi-和负原点)。在无遮挡双屏上核对副屏输入、跨屏窗口、光标热点和实际像素。

## 后续集成和产品

- [ ] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留任何 Agent 都能使用的通用接口。
- [ ] [先用少量 Agent 验证可选的会话传图](plan/agent-integration.md#首批验证)。建议从 Codex、Pi 开始，分别验证会话识别、恢复和当前轮读图。
- [ ] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。包括 Claude Code、dsh、OpenCode、Gemini CLI 等，按实测能力补齐支持。
- [ ] [通过 C 接口嵌入桌面核心](plan/product-architecture.md#通过-c-接口嵌入桌面核心)。独立分发 C 头文件和库，用 C、Python 验证进程内操作、内存取图、资源释放和用户接管。
- [ ] [设计内置 Agent 与子代理](plan/product-architecture.md#工具与子代理)。验证直接操作、委托、子任务并行与取消、MCP 和 Skill。
- [ ] [实现显式结束和主动压缩](plan/product-architecture.md#完成与上下文压缩)。以 `handoff` 判断任务状态，验证三种 `compact` 调用与自动压缩、会话恢复的衔接。
- [ ] [接入搜索和网页读取](plan/product-architecture.md#搜索与网页读取)。优先服务端搜索，允许配置外部搜索，独立支持 `webfetch`。
- [ ] [支持 Agent 多模态输入](plan/product-architecture.md#多模态输入)。验证 CLI 和嵌入接口传入媒体，遇到不支持的模态时整条拒绝。
- [ ] [开发独立产品外壳](plan/product-architecture.md#产品外壳)。支持浮窗输入、粘贴图片、录音、语音转文字退避、可选语音唤醒和外壳专用的 TTS 等工具。
- [ ] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。保持 CLI 单文件独立可用，确认嵌入方无需引入外壳依赖。

# 待办

- [ ] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留任何 Agent 都能使用的通用接口。
- [ ] [先用少量 Agent 验证可选的会话传图](plan/agent-integration.md#首批验证)。建议从 Codex、Pi 开始，分别验证会话识别、恢复和当前轮读图。
- [ ] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。包括 Claude Code、dsh、OpenCode、Gemini CLI 等，按实测能力补齐支持。
- [ ] [设计内置 Agent](plan/product-architecture.md#内置-agent)。默认由强模型主导，验证极简工具集、MCP 和 Skill，对比一个桌面工具与拆分 `use`、`exec` 的方案。
- [ ] [开发独立产品外壳](plan/product-architecture.md#产品外壳)。支持浮窗输入、粘贴图片、语音输入、可选语音唤醒和外壳专用的 TTS 等工具。
- [ ] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。保持 CLI 单文件独立可用，确认嵌入方无需引入外壳依赖。

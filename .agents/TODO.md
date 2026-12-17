# 待办

## 当前主线

- [ ] [先补齐 use 的桌面操作](plan/computer-use.md#第一阶段-补齐操作能力)。按指针与区域观察、组合操作、窗口与控件、连续任务的顺序验收。
- [ ] [先做收益明确的优化](plan/computer-use.md#第二阶段-先做收益明确的优化)。检查引用库和编译结果，再处理分配、复制、进程与 IPC 开销。
- [ ] [深入优化热点](plan/computer-use.md#第三阶段-深入优化热点)。分平台优化采集与同步，对计算热点比较 SIMD、C 和汇编。

## 后续集成和产品

- [ ] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留任何 Agent 都能使用的通用接口。
- [ ] [先用少量 Agent 验证可选的会话传图](plan/agent-integration.md#首批验证)。建议从 Codex、Pi 开始，分别验证会话识别、恢复和当前轮读图。
- [ ] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。包括 Claude Code、dsh、OpenCode、Gemini CLI 等，按实测能力补齐支持。
- [ ] [通过 C 接口嵌入桌面核心](plan/product-architecture.md#通过-c-接口嵌入桌面核心)。独立分发 C 头文件和库，用 C、Python 验证进程内操作、内存取图、资源释放和用户接管。
- [ ] [设计内置 Agent](plan/product-architecture.md#内置-agent)。默认由强模型主导，验证极简工具集、MCP 和 Skill，对比一个桌面工具与拆分 `use`、`exec` 的方案。
- [ ] [开发独立产品外壳](plan/product-architecture.md#产品外壳)。支持浮窗输入、粘贴图片、语音输入、可选语音唤醒和外壳专用的 TTS 等工具。
- [ ] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。保持 CLI 单文件独立可用，确认嵌入方无需引入外壳依赖。

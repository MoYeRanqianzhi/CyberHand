# 外部 Agent 调用与截图回传

目标是让主模型通过 CLI 操作桌面后快速看到结果。先完成通用接口和少量客户端的闭环，再按需求扩展。首批名单为建议。

## 通用 CLI

- 现有临时文件、显式保存和内存传递方式见 [截图与读图](../../README.md#截图与读图)。Windows 与 Linux 已验证按任务分目录、文件不覆盖和 `--base64` 不写截图文件。
- 对比宿主读图工具、管道输出和会话图片回传的开销，考虑远程执行时调用端无法访问本地路径的情况。
- 用 `use` 直接操作电脑，用 `exec` 委托执行模型完成任务。核对两种命令的会话参数与输出约定。未适配的调用方也要能取图，避免把大段 Base64 当作聊天文本。

## 首批验证

建议先验证 Codex 和 Pi。每次默认新建 CyberHand 任务。外部对话 ID 仅用于查找，和 `--session` 或 `CYBERHAND_SESSION` 指定的任务 UUID 分开。`--continue` 优先匹配当前对话，仅在无法识别时按目录恢复。现有索引见 `crates/cyberhand-use/src/session.rs:78`。

1. 验证调用方如何提供当前对话 ID，覆盖同目录并发对话、切换对话和缺失 ID。已识别的对话没有历史时不能误接其他任务。
2. 分别验证宿主工具返回图片、通过协议向指定对话传图、按 ID 恢复已有会话。优先试能在当前轮返回图片的工具接口，检查是否额外启动一轮或重复执行命令。
3. 会话传图保持可选。评估会话文件插入时，先查宿主的写入与同步约定，避免并发修改活动日志。目标无法确认或不支持图片时，保留通用读图方式，明确报告回传状态。
4. 在 Windows 和 Linux 上核对接收端读到的图、尺寸和目标会话，记录从截图到可读的耗时与额外工具调用次数。用离线测试先验证传输，模型实际读图另行验收。

参考 ACP v1 的 `session/load`、`session/resume` 和图片内容块。前两者分别带历史回放和不带历史回放，均不能单凭会话 ID 保证向活动轮次追加图片。可对照 `Attamusc/pi-acp` 的 `src/agent.ts:289`、`svkozak/pi-acp` 的 `src/acp/agent.ts:562` 和 `agentclientprotocol/codex-acp` 的 `src/CodexAcpServer.ts:5989`。

## 后续适配

逐步覆盖 Claude Code、DeepSeek Harness（dsh）、OpenCode、Gemini CLI 及其他主流 Agent。按客户端和版本记录对话 ID 来源、恢复方式、当前轮图片回传、限制和回退路径。已有环境变量识别只说明可以匹配历史，不能据此标记完整支持。每新增一个客户端，用首批相同的场景验收。

核对 dsh 时可从 `deepseek-ai/deepseek-harness` 的 `packages/api/terminal-controller/src/index.ts:459` 追踪 `DSH_SESSION_ID` 的来源，再用 `packages/acp/acp/src/index.ts:188` 核实图片能力。Claude Agent ACP 的图片转换见 `agentclientprotocol/claude-agent-acp` 的 `src/prompt-to-claude.ts:98`。这两处源码都需要结合实际宿主和模型验证。

# 外部 Agent 调用与截图回传

外部 Agent 可以用 CLI 或只读 stdio MCP 工具取得桌面图片。调用方法见 [截图与读图](../../docs/desktop-control.md#截图与读图)。

## 通用 CLI

`use screenshot` 可返回唯一临时文件、显式新文件或内存中的 `jpeg_base64`，都带像素尺寸、原点和任务 ID。适合在本机用宿主读图工具，或让调用端将字节解码为图片。共享进程的 `mcp` 直接通过 `tools/call` 交付图片和 JSON 文本，不需要宿主读取路径、构造另一轮用户消息或重写活动日志。调用方可保存工具结果，CyberHand 日志只保留动作摘要。

`tests/screenshot_mcp.py` 在 Windows 和隔离 X11 使用真实 CLI、空 PATH、Pillow 和本地管道。检查区域、双屏色块、非法输入、同目录并发任务、按对话恢复与 UUID 切换，比较不同交付路径。双屏用 `--xvfb` 和一个未运行窗口管理器的 1600×900 Xvfb。无光标的单次截图可在独立任务并行，输入和可见的坐标光标仍独占。

## 首批验证

`crates/computer-use/src/session.rs` 中的调用方 ID 仅用于匹配历史，`session` 字段一直使用 CyberHand 任务 UUID。CLI 的 `--continue` 仅在不认识调用方时按目录恢复。MCP 的 `resume` 缺少调用方标识即报错，显式 `session` 可以跨工具调用。新建任务忽略 MCP 进程继承的 `CYBERHAND_SESSION`。

`tests/agent_screenshot.py` 使用实际安装的客户端、独立配置、新会话和恢复后的第二轮。用仅有回环接口的网络命名空间和 Xvfb 隔离，避免接触用户数据。模型协议对端只返回一次指定屏幕区域的工具调用，逐个解码下一请求里的图片，对照宿主会话 ID、单个 CyberHand 日志和实际截图数。仅验证工具和协议，不能证明模型能读懂内容。

```sh
unshare -Urn bash -ec '
  ip link set lo up
  xvfb-run -a -s "-noreset -screen 0 1280x800x24" python3 -B tests/agent_screenshot.py target/release/cyberhand codex /path/to/codex
'
```

将最后两个参数换成对应客户端名和路径。客户端需要的 Node 等运行时仅用于外部验收。Codex 的 MCP 环境需显式转发 X11 变量，Pi 开启内置 MCP 扩展并设置直接暴露工具，Gemini 同样需要传入显示信息。测试使用新建的空项目，不应对普通项目修改信任设置。

## 后续适配

2026-12-22 在隔离 Linux 桌面验证以下客户端的新建和恢复流程。每种都通过了 `screenshot` 一次调用返回一张新增图片的检查。表中环境变量只在对应进程实际传入时有效。除 Codex 之外，恢复后取图都使用显式的 CyberHand UUID，不假设 MCP 进程会收到宿主 Shell 的变量。

| 客户端 | 宿主恢复方法 | 识别依据 |
| --- | --- | --- |
| Codex CLI 0.179.0 | `exec resume THREAD` | MCP 请求的 `_meta.threadId` 与新建和恢复时实际线程 ID 匹配，Shell 对应 `CODEX_THREAD_ID` |
| Pi 1.10.0 | `--session-id ID` | Shell 工具可提供 `PI_SESSION_ID`，可在宿主禁用 |
| Claude Code 2.1.353 | `--resume ID` | 可显式传 `CLAUDE_CODE_SESSION_ID`，不假设自动注入 |
| DeepSeek Harness 0.3.0-rc.2 | `headless --session-id ID` | 终端控制器提供 `DSH_SESSION_ID` |
| OpenCode 1.19.6 | `run --session ID` | Shell 工具可提供 `OPENCODE_SESSION_ID` |
| Gemini CLI 0.74.1 | `--resume latest` 并核对原 UUID | Hook 环境可提供 `GEMINI_SESSION_ID`，其他调用按实际变量判断 |

检查新版本时核对实际协议请求。已知宿主会过滤环境变量，多个服务也可能共用一个进程。普通 CLI 仍提供图片路径和管道传图。ACP 的加载或恢复不保证能给进行中轮次追加图片，因此当前通过宿主支持的工具结果返回图片。

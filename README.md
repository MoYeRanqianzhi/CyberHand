# CyberHand

CyberHand 是用 Rust 编写的桌面操作 CLI，供外部 Agent 在 Windows 和 Linux X11 上调用。两种操作方式可以在同一任务中切换。

| 命令 | 用途 |
| --- | --- |
| `cyberhand use screenshot` | 直接操作电脑，每次执行一个动作，无需模型 |
| `cyberhand exec "找出当前文档的交付日期"` | 用自然语言描述任务，交给快速执行模型完成 |

另有两个命令名预留给后续功能，当前版本尚未开放。

- `cyberhand run` 用于执行脚本或预先编排的多步操作。
- `cyberhand agent` 启动内置 Agent，由主模型规划任务并调度执行模型。

在其他 Rust 项目里可以直接嵌入 [cyberhand-use](crates/cyberhand-use/README.md)。该包独立提供操作、截图、光标、标签和会话管理，无需引入模型传输依赖。

## 构建与试用

使用 Rust 1.95 或更高版本，在有桌面的当前用户会话中运行。下面以 PowerShell 为例，Linux 可将可执行文件路径改为 `./target/release/cyberhand`。

```powershell
cargo build --release --locked
$ch = ".\target\release\cyberhand.exe"
& $ch use --help
$shot = & $ch use screenshot | ConvertFrom-Json
$shot | Select-Object session, path, width, height
& $ch use --session $shot.session wait 200
```

`use` 不需要模型配置。坐标从主屏幕左上角开始，以截图原始像素为单位。如果调用方展示的是缩略图，应将坐标按原图宽高换算后再操作。

| 用途 | 额外依赖 |
| --- | --- |
| Windows 坐标操作 | 交互式 Windows 桌面，目标程序需允许当前进程输入 |
| Linux 坐标操作 | X11 与 XTEST。光标还使用 SHAPE 和 XFixes 4。暂不支持原生 Wayland |
| 无障碍操作 | `agent-desktop` 原生程序。Windows 要求 1.4.0 及以上，Linux 需要 AT-SPI 与用户会话总线 |
| Skydive | PATH 中的 FFmpeg，需有 libx264 和 gdigrab 或 x11grab |

无障碍程序可以用 `CYBERHAND_AGENT_DESKTOP` 指定绝对路径，也可放入 PATH。Windows 支持与 CyberHand 同目录的 `agent-desktop.exe`，也会检查 npm 安装目录中的原生二进制。旧版 Windows 适配器会让部分控件自动获得焦点，CyberHand 会拒绝使用它。

## 截图与读图

外部 Agent 可将 `use screenshot` 返回的绝对路径 `path` 直接交给本机读图工具。`width` 和 `height` 是 JPEG 原图的像素尺寸。每次截图使用独立文件名，同一任务连续截图也不会覆盖上一张。

| 调用 | 保存方式 |
| --- | --- |
| `cyberhand use screenshot` | 在系统临时目录按任务保存 JPEG，返回 `path` |
| `cyberhand use screenshot --output "review 1.jpg"` | 保存到指定的新文件，返回绝对路径。也可写成 `screenshot "review 1.jpg"` |
| `cyberhand use screenshot --base64` | 直接在 JSON 的 `jpeg_base64` 中返回图片，不写截图文件。适用于两端不共享文件系统的情况 |

默认目录在 Windows 上为系统临时目录下的 `cyberhand\screenshots\<任务 UUID>\`。Linux 使用 `$TMPDIR/cyberhand-<UID>/screenshots/<任务 UUID>/`，未设置 `TMPDIR` 时从 `/tmp` 开始。Linux 的专属目录和文件仅限当前用户访问。临时目录不可用时会报错，不会改写到项目目录。

CyberHand 不主动删除截图。系统可能随时回收临时文件，也可能长期保留。需要长期保存时用 `--output` 指定文件名，父目录必须存在，已有文件不会被覆盖。需要避免截图落盘时用 `--base64`，并避免记录标准输出。`exec` 内部的画面观察不写入截图目录。

## 把任务交出去，再接手

```powershell
$result = & $ch exec "在当前文档中找到交付日期，遇到需要判断的内容就交接" | ConvertFrom-Json
if ($result.status -eq "handoff") {
    & $ch use --session $result.session screenshot
}
```

主模型读图并完成需要判断的步骤后，可运行 `cyberhand exec --session <UUID> "继续核对交付日期"`。如果是用户移动鼠标触发交接，应等待用户允许继续。

常规调用向标准输出写一个 JSON 对象，包含 `session`、`input`、`cursor` 和状态。委托结果还会报告实际传输方式、动作数和帧数。先看 `status` 再决定后续操作。

| 状态 | 含义 |
| --- | --- |
| `ok` | 直接操作完成 |
| `done` | 执行模型报告任务完成 |
| `handoff` | 需要主模型判断、用户确认或用户已接管。退出码为 0，任务未必完成 |
| `error` | 失败，退出码非零。部分动作可能已经送达，先检查当前状态再决定是否重试 |

每次调用默认创建独立的任务。跨调用操作同一任务时，优先显式传递返回的 UUID。

- `--session <UUID>` 恢复指定任务。没有命令行选择器时，也可以用 `CYBERHAND_SESSION`。
- `--continue` 恢复当前调用方对话的最近任务。如果没有识别到调用方对话，则按当前目录查找。已识别对话但没有匹配记录时会报错，防止误接其他 Agent 的任务。
- 依次检查 `CODEX_THREAD_ID`、`CODEX_SESSION_ID`、`PI_SESSION_ID`、`OPENCODE_SESSION_ID`、`CLAUDE_CODE_SESSION_ID` 和 `GEMINI_SESSION_ID`。只有调用方确实传入这些变量时才可识别。
- 同一任务同时只允许一个写入者。恢复时保留初始目标及最近的文字事件，重新观察桌面。每个会话的 JSONL 记录保存在配置目录的 `sessions/` 中。

## 模型和观察方式

配置文件位于 Windows 的 `%APPDATA%\cyberhand\config.json` 或 Linux 的 `$XDG_CONFIG_HOME/cyberhand/config.json`（默认 `~/.config/cyberhand/config.json`）。可用绝对路径 `CYBERHAND_HOME` 改变配置和任务存储目录。

下例用 `gpt-6.1-terra` 演示一个已经接入 Skydive 的服务。域名为占位值，需填写自己获授权的完整接口地址。仅有图片接口时设置 `supports_skydive` 为 `false` 并省略 `skydive_url`。模型名称本身不能证明服务提供 Skydive 协议。

```json
{
  "default": "terra",
  "models": {
    "terra": {
      "model": "gpt-6.1-terra",
      "supports_skydive": true,
      "skydive_url": "https://model.example.invalid/skydive",
      "image_url": "https://model.example.invalid/v1/chat/completions",
      "api_key_env": "CYBERHAND_MODEL_KEY"
    }
  },
  "cursor": {
    "enabled": true,
    "required": false,
    "name": "CyberHand",
    "detail": "name"
  }
}
```

`--model terra` 选择配置项。接口密钥只通过配置指定的环境变量读取。除回环地址外，接口必须使用 HTTPS 或 WSS。模型能力只能在配置中声明，CLI 没有覆盖开关。Skydive 连接失败会报错，避免将同一桌面画面自动转发到其他服务。

| `exec --vision` | 画面如何发送 |
| --- | --- |
| `continuous`（默认） | 支持 Skydive 时以 WebRTC 发送 H.264 单向屏幕视频，目标 15 FPS。否则持续采集 JPEG，目标 5 FPS |
| `single` | 每轮自动发送一张新截图。同一轮可以执行多条动作 |
| `on-demand` | 首轮不发图。模型请求截图后只在下一轮附一张图 |

持续 JPEG 可通过模型配置中的 `jpeg_stream_url` 接入兼容 Realtime 文本输出和 `input_image` 的 WebSocket 服务，模型回复期间仍发送新帧。只有 `image_url` 时使用 Chat Completions，每轮只发送动作结束后采集的最新 JPEG。HTTP 路径支持 JSON 和 SSE，完整动作行可以提前执行，断流不会重放。

## 两种输入方式

**坐标操作**默认占用真实鼠标和键盘。每个用户同时只能有一个坐标操作者。检测到用户移动指针、按键或鼠标按下状态变化时，停止后续输入并释放拖动中的按键。状态检查依靠采样，极短的按键或滚轮事件可能不会触发接管。

```text
screenshot [--output 文件 | 文件 | --base64]
move X Y                  click X Y [left|middle|right]
double X Y                drag X Y X2 Y2  scroll DX DY
press ctrl+l              text "内容"      wait 毫秒
```

滚动正数向右或向下。Linux 文本输入依赖当前 X11 键盘布局，可用空键码临时映射扩展字符。长文本和快捷键操作前应先确认焦点。

**无障碍操作**通过 Windows UI Automation 或 Linux AT-SPI 操作控件。不同任务可以并行，且不会转为坐标点击。优先指定 `--window-id` 或 `--app` 限定观察范围。

```powershell
& $ch use --input accessibility list-windows
$tree = & $ch use --input accessibility --window-id $windowId snapshot | ConvertFrom-Json
$tree.data
& $ch use --input accessibility --session $tree.session check $ref
& $ch exec --input accessibility --window-id $windowId "查看复选框是否已勾选"
```

将 `$windowId` 设为窗口列表返回的 ID，将 `$ref` 设为快照中该控件的完整 `ref_id`。引用只在所属任务中使用，界面改变后应重新获取。可用动作包括 `click`、`set-value`、`toggle`、`check`、`uncheck`、`expand`、`collapse`、`scroll-to` 和 `scroll`。无障碍委托每轮向 `image_url` 发送新的文字控件树，无需图片，不能指定 `--vision`。

## Agent 光标

<img src="docs/cursors.png" alt="浅色和深色背景上的黑色坐标光标及蓝、绿、橙三种无障碍光标" width="640">

坐标光标固定为黑色，跟随系统指针，结束时恢复原指针。无障碍光标按任务自动分色，有控件位置时才显示。普通按钮指向中心，复选框和单选按钮优先指向可见的方框或圆点。Windows 原生按钮会按布局识别右侧标记，Linux 按常见的左侧布局估算。使用 `--cursor-color '#BA4871'` 为该任务指定并记住颜色。

默认显示光标和名称。用 `--cursor-detail pointer|name|title|summary` 选择仅指针、名称、自动标题或实时动作摘要。标题由本地规则从目标中提取类别。输入文字时摘要只显示字符数。配置 `cursor.required` 为 `true` 时始终启用，并拒绝 `--no-cursor`。

## 数据边界与测试

`exec` 会把任务文本和所选观察发送到配置的服务。屏幕和控件树都可能含敏感信息。任务日志保留用户指令、操作摘要和模型结果，不保存截图、控件树或 `text` 与 `set-value` 的输入内容。显式指定的截图文件由调用者管理。避免在任务描述和命令行中填写密钥。

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo build --locked
python tests/desktop.py target/debug/cyberhand
python tests/accessibility.py target/debug/cyberhand
cargo test --locked --test transport -- --ignored --nocapture
```

后三项需要空闲的交互式桌面。Windows 路径加 `.exe`。桌面测试使用 Tk，会移动鼠标并发送按键。无障碍测试会比较勾选前后的控件像素和光标位置。Windows 使用原生控件，Linux 需要 GTK 3 和 AT-SPI 会话。在 Xvfb 中运行无障碍测试时，先启动 IceWM 等窗口管理器，供 `list-windows` 枚举测试窗口。传输测试使用 FFmpeg 和本地回环对端，不需要在线模型或 API 密钥。

## 许可

[MIT](LICENSE)

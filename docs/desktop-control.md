# 桌面控制与屏幕批注指南

> 不徐不疾，得之于手而应于心。
> ——《庄子》

`cyberhand use`（短命令 `ch use`）让你逐条指挥桌面：截图、移动指针、点击与输入、读写无障碍控件，或在任意应用上方留下批注。`cyberhand mcp` 则把截图作为图片直接送回支持 MCP 的 Agent 对话。两者都不需要配置模型。坐标输入驱动真实的键盘和鼠标，同一时刻只有一个操作者；无障碍输入按控件语义操作，不同任务可以并行；无论哪种方式，用户都能随时叫停。想把整段任务交给模型观察和执行，请看[任务委托](agent-and-exec.md#委托与交接)。

- [单次执行与常驻服务](#单次执行与常驻服务)
- [截图与读图](#截图与读图)
- [屏幕批注](#屏幕批注)
- [多显示器与坐标](#多显示器与坐标)
- [坐标输入](#坐标输入)
- [无障碍输入](#无障碍输入)
- [Agent 光标与平滑移动](#agent-光标与平滑移动)
- [安全停止与人工接管](#安全停止与人工接管)

## 单次执行与常驻服务

如果后续操作取决于前一次观察，用 [`ch run`](run.md) 在一个进程里编排条件、循环、批次与结果核验。脚本可沿用 `use` 的桌面会话，坐标按所选屏幕计算，默认主屏。

偶尔操作一次，直接运行 `cyberhand use screenshot` 即可。没有后台服务时，当前进程做完动作就退出，普通动作不会自动启动服务。需要连续操作时，先在目标桌面启动常驻服务，此后普通的 `use` 命令会自动接入，结果中的 `execution` 字段注明本次是 `once` 还是 `daemon`。服务运行期间仍可用 `--once` 强制单次执行。两种方式共用任务记录和输入锁。

```sh
cyberhand use --once screenshot
cyberhand use daemon start
cyberhand use daemon status
cyberhand use screenshot
cyberhand use --continue wait 100
cyberhand use daemon stop
```

重复启动会返回已有服务的 PID。停止服务会取消正在处理的动作，释放输入锁，并断开所有长连接。只有找不到服务时，普通命令才改为单次执行；服务忙、身份校验失败或响应丢失都会直接报错。已经发出的输入可能已经生效，重试前请先观察桌面。

[屏幕批注](#屏幕批注)要在命令退出后继续显示，因此默认按需启动常驻服务。只需短暂指示时，可以用 `--once annotate laser`，或为笔迹指定 `--duration-ms` 再加上 `--once`。

升级后，如果后台服务不支持当前的停止协议，`use daemon status` 会返回 `warning`，客户端也会在发送动作前拒绝这条连接。确认其他任务都已结束后，依次运行 `cyberhand use daemon stop` 和 `cyberhand use daemon start`。

### 结果与任务

每个桌面请求向标准输出写一行 JSON，先看 `status` 再决定下一步：`ok` 表示操作完成；`handoff` 时先检查 `reason`，`user_stop` 表示用户叫停；`error` 表示失败，退出码非零，部分动作可能已经送达。创建或恢复任务后，结果包含 `session`、`input` 和 `cursor`。`pointer` 与 `list-displays` 直接返回观察结果，既不创建也不恢复任务。

需要任务的操作默认新建独立会话。跨调用操作同一任务时，优先显式传递返回的 UUID：`--session <UUID>` 恢复指定任务；`--continue` 恢复当前调用方对话的最近任务，识别不到调用方对话时按当前目录查找，已识别对话却没有匹配记录时会报错，以免误接其他 Agent 的任务；没有命令行选择器时，也可以用环境变量 `CYBERHAND_SESSION` 指定任务。同一任务同时只允许一个写入者。调用方对话的识别规则见[交接与结果](agent-and-exec.md#交接与结果)。

### 高频长连接

频繁启动 CLI 仍有进程开销。外部 Agent 可以在启动常驻服务后保留一个 `cyberhand use connect` 子进程：向标准输入逐行写入 JSON 字符串数组，参数与 `use` 之后的动作参数一致；读完一行 JSON 结果，再发送下一条。关闭标准输入即结束这条连接，常驻服务继续运行。

```python
import json
import subprocess

with subprocess.Popen(
    ["cyberhand", "use", "connect"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    text=True, encoding="utf-8",
    creationflags=getattr(subprocess, "DETACHED_PROCESS", 0),
) as client:
    def action(*args):
        try:
            print(json.dumps(args), file=client.stdin, flush=True)
        except BrokenPipeError:
            # 空闲时触发的停止可能已把最终回执留在标准输出里。
            pass
        line = client.stdout.readline()
        if not line:
            raise RuntimeError("CyberHand connection closed")
        result = json.loads(line)
        if result["status"] != "ok":
            raise RuntimeError(result.get("error") or result.get("message") or result["status"])
        return result

    shot = action("screenshot")
    print(shot["path"], shot["width"], shot["height"])
    action("--session", shot["session"], "wait", "100")
```

示例在 Windows 上以 `DETACHED_PROCESS` 启动管道客户端，省去为它分配控制台的开销，代价是控制台的 Ctrl+C 不会传给客户端。需要从控制台中断当前动作时，删去 `creationflags` 一行，让客户端连接到当前控制台。

**光标与授权**　建立连接时不占用鼠标。Windows、macOS 与 X11 上第一次显示光标后，两条指令之间会保留光标和停止快捷键监听：坐标光标跟随实际指针，用户移动鼠标也会带着它走，摘要模式在等待时显示“等待指令”。查询指针、显示器、窗口或控件不会清掉已有光标，查询结果里的 `cursor` 只描述本条指令。Wayland 连接只保留本连接的门户授权，等待期间不持有键鼠锁。

**与其他客户端共处**　坐标光标显示期间，其他客户端仍能查询桌面、操作独立的无障碍控件，但不能同时接管物理输入。关闭标准输入或断开连接会恢复系统指针并释放占用。只想暂时让出鼠标时，发送 `["--no-cursor","wait","0"]`，下一次启用光标的动作会重新显示它。启用 `cursor.required` 时，只能通过结束连接或改用无障碍操作来让出坐标光标。

**任务选择**　每一行仍按自己的 `--session`、`--continue` 或客户端环境变量选择任务，默认新建。

**停止**　调用方应检查每一行的 `status`。用户按快捷键停止时，`use connect` 输出一条带 `reason=user_stop` 的最终结果，丢弃预读的命令并结束连接。**等待输入时也可能主动收到这条结果**，此时其中的 `session` 指向最后显示光标的任务。需要在思考期间立即响应停止的调用方，应持续读取标准输出。常驻服务仍在运行；请清空待执行队列，等用户明确允许后再建立新连接。

**限制**　不要在连接中发送 `daemon`、`connect`、`--once` 或模型命令。单行请求和包含会话信息的 IPC 请求各限 512 KiB。旧版服务不支持保留光标时，`use connect` 会在发送桌面动作前提示重启服务。

### 隔离与空闲行为

常驻服务只接受本机连接。Windows 使用禁止远程访问的命名管道，核对用户、登录会话、完整性级别和提权状态；Linux 使用抽象 Unix 套接字，双方核对 UID。请在同一个配置目录和桌面环境中启动并使用服务，更换桌面会话或总线后重启服务。

同一用户、同一权限范围内的其他程序同样能调用服务并操作桌面，任务 UUID 和调用方对话 ID 只用于选择任务。请只在受信任的用户环境中运行。

服务最多接受 32 个操作连接，另留两个短时连接用于查询和停止。空闲时既不采集屏幕，也不轮询指针；`use connect` 等待指令时通过系统事件跟随鼠标。普通坐标命令结束时立即恢复系统指针，窗口和字体最多缓存 2 秒。每次创建或恢复任务时，服务都会重新读取光标和停止快捷键设置，`pointer` 和 `list-displays` 跳过这一步。延迟与资源占用的实测见[性能实测](benchmarks.md#直接控制与常驻服务)。

## 截图与读图

`use screenshot` 返回 JPEG 的绝对路径 `path`，外部 Agent 可以直接交给本机读图工具；`width` 和 `height` 是原图的像素尺寸。每次截图都使用独立的文件名，同一任务连续截图也不会覆盖上一张。常驻服务通过本机 IPC 返回 JPEG 字节，由客户端按自己的临时目录、工作目录和输出参数保存或编码，服务本身不接收输出路径。

| 调用 | 保存方式 |
| --- | --- |
| `cyberhand use screenshot` | 在系统临时目录按任务保存 JPEG，返回 `path` |
| `cyberhand use screenshot --region 120 80 640 360` | 从桌面坐标 `(120, 80)` 开始，只采集 640×360 像素。可配合选屏、文件名或 `--base64` |
| `cyberhand use screenshot --output "review 1.jpg"` | 保存到指定的新文件并返回绝对路径，也可写成 `screenshot "review 1.jpg"` |
| `cyberhand use screenshot --base64` | 在 JSON 的 `jpeg_base64` 中直接返回图片，不写截图文件，适合两端不共享文件系统的情况 |

默认目录在 Windows 上是系统临时目录下的 `cyberhand\screenshots\<任务 UUID>\`。Linux 使用 `$TMPDIR/cyberhand-<UID>/screenshots/<任务 UUID>/`，未设置 `TMPDIR` 时从 `/tmp` 开始，专属目录和文件仅限当前用户访问。临时目录不可用时直接报错，不会改写到项目目录。

CyberHand 不主动删除截图，系统可能随时回收临时文件，也可能长期保留。需要长期保存时用 `--output` 指定文件名，父目录必须已存在，已有文件不会被覆盖。不希望截图落盘时用 `--base64`，并避免记录标准输出。`exec` 内部的画面观察不写入截图目录。

### 局部截图

`--region X Y WIDTH HEIGHT` 由系统直接采集矩形内的像素。默认按全桌面坐标定位，允许负原点；指定 `--display ID` 时，`X Y` 从这块屏幕的左上角算起。宽高必须为正，矩形必须完整落在一块屏幕内，越界、跨屏或落入屏幕间隙都会报错。

返回的 `origin` 始终是图片左上角的全桌面坐标。把图片内的点加上 `origin`，就能交给不带 `--display` 的 `move` 或 `click`；继续使用同一个 `--display` 时，只需加上截取时传入的 `X Y`。例如区域从屏内 `(120, 80)` 开始，图中的 `(10, 20)` 就对应屏内的 `(130, 100)`。

### 把截图送回当前对话

支持 MCP 图片的 Agent 可以按需启动 `cyberhand mcp`，在当前工具结果里直接收到 JPEG。这个本地标准输入输出服务默认只提供 `list_displays` 和 `screenshot` 两个工具，无需配置 CyberHand 模型、启动常驻服务，也不改写宿主的会话文件。要操作网页，请单独启用[浏览器工具](browser.md#mcp)。**图片会进入调用方的上下文，可能被宿主保存或发给它的模型，请只向可信调用方开放。**

在使用 `mcpServers` 的客户端中加入下列条目。建议把 `command` 写成可执行文件的绝对路径。Pi 可以给条目加上 `"exposure":"direct"`，让工具直接出现在模型的工具列表中。

```json
{
  "mcpServers": {
    "cyberhand": {"command":"cyberhand","args":["mcp"]}
  }
}
```

Codex 的写法如下，最后一行用于 X11。其他客户端若默认过滤桌面环境变量，同样需要通过各自的环境转发设置传入当前会话的 `DISPLAY` 和 `XAUTHORITY`。自定义数据目录时，让 CLI 和 MCP 使用相同的 `CYBERHAND_HOME`。

```toml
[mcp_servers.cyberhand]
command = "cyberhand"
args = ["mcp"]
env_vars = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_SESSION_TYPE", "CYBERHAND_HOME"]
```

- **取图**　`screenshot({})` 读取主屏；`screenshot({"display":"ID","region":[120,80,640,360]})` 按选中屏幕的局部坐标取图，不指定屏幕时，区域按全桌面坐标解释。成功时第一块内容是图片，第二块是包含 `origin`、`width`、`height`、`display` 和 `session` 的 JSON 文本。单张 JPEG 上限 32 MiB，宿主的限制可能更小。
- **任务**　每次调用默认新建桌面任务。传 `{"session":"任务 UUID"}` 继续指定任务，同一 UUID 也能交给 `use --session` 或 `exec --session`。MCP 进程忽略启动时的 `CYBERHAND_SESSION`。能识别调用方会话时，可以改用 `{"resume":true}`，例如 Codex 会传入 `threadId`；没有标识时请传任务 UUID，以免共享同一目录的对话串用任务。
- **并发**　用户允许隐藏光标时，`mcp --no-cursor` 和 `use --no-cursor screenshot` 支持不同任务并发只读截图。带坐标光标的操作和物理输入仍然独占，同一任务也不能由多个调用同时写入。
- **宿主不传图片块时**　改用本机读图工具读取 `path`，或在调用端解码 `--base64` 的结果。不要把整段 Base64 当作聊天文字，也不要向运行中的宿主 JSONL 追加记录。

在隔离的 X11 桌面上，用 Codex CLI、Pi、Claude Code、DeepSeek Harness、OpenCode 和 Gemini CLI 连接本地模型协议对端，已验证新建和恢复对话后各调用一次工具，都能把图片送进下一次模型请求。复现方法和各客户端配置见[跨客户端测试](../tests/agent_screenshot.py)。这项测试核对的是实际发送的图片和会话归属，并未评估模型的识图准确率。

### Windows 的采集路径

常驻服务首次读取小区域时，直接在进程内采集。大图由同一个 CLI 可执行文件启动短时采集进程，连续请求复用这个进程；它空闲 500 毫秒后关闭管道并退出，让系统回收桌面映射和显卡驱动资源，因此首张大图包含进程启动开销。单次 CLI 和默认的 [Rust 宿主](../crates/computer-use/README.md)都在进程内完成截图。

在同一显示器上连续截取相同尺寸的大图时，采集进程和 Rust 宿主先用 GDI。JPEG 字节数连续两次变化后，下一次请求会尝试 DXGI 桌面复制，Skydive 视频流也可以使用 DXGI。移动截图区域时重新校验坐标，并复用已有缓冲区。DXGI 只接受本次读取开始之后提交的画面：没有新画面、只有指针变化、无法排除光标、输出不受支持或设备失效时，都会改用 GDI 重新读屏；连续四次回退后，这个采集器不再尝试 DXGI。显示器身份或布局改变会报错，需要重新选屏。

## 屏幕批注

`cyberhand use annotate` 在应用上方作画，保留应用的焦点和系统指针位置，用户可以直接点击笔迹下方的控件。要把线条画进应用内的文档，请改用[连续笔画](#连续笔画) `use stroke`。

```sh
cyberhand use annotate arrow 150 240 350 280 --layer guide
cyberhand use --continue annotate text 120 200 --text "从这里开始" --size 20 --layer guide
cyberhand use --continue annotate copy 0 100 --layer guide --to-layer draft
cyberhand use --continue annotate move 20 -10 --layer draft
cyberhand use --continue annotate undo
cyberhand use --continue annotate list
cyberhand use --continue annotate clear
cyberhand use --once annotate laser 120 160 260 155 380 200 --duration-ms 850
```

首条命令返回 `session`。同一调用方可以用 `--continue` 继续；并行工作时，建议用 `--session UUID` 明确指定隔离区。CLI 默认使用全桌面像素，`--display ID` 切换为屏内像素。单条笔迹必须落在同一块屏幕内，`list` 返回的点始终相对笔迹所在的显示器。

| 操作 | 用法 |
| --- | --- |
| 线条与区域 | `line`、`arrow`、`rect`、`ellipse`、`highlight`、`spotlight` 后跟两点，`path` 和 `polygon` 接收连续顶点。可选 `--color "#RRGGBB"` 和 `--width 像素`，矩形、椭圆和多边形支持 `--fill` |
| 文字、编号与贴图 | `text X Y --text "说明"`、`badge X Y --text 1`、`image 文件 X Y --scale 2`。坐标指左上角，字号用 `--size`。PNG 和 JPEG 等比缩放，整张图须完整落在一块屏幕内 |
| 激光笔与橡皮 | `laser` 沿路径移动，并从起点逐段消退，默认 1200 毫秒，可设 100 至 10000 毫秒。`erase` 接受一个点或一条路径，`--width` 控制直径，只擦除同层较早的笔迹，可以撤回 |
| 笔迹 | 从 `data.results` 或 `list` 取得 ID。`delete ID` 删除；重画时加 `--id ID` 原位替换。`move DX DY` 和 `copy DX DY` 用一个或多个 `--id ID` 选择笔迹，也可用 `--layer 名称` 选择整层。移动保留 ID，复制返回新旧 ID 对照 |
| 图层 | 新名字自动建层，默认图层为 `main`。`create`、`show`、`hide`、`raise`、`lower`、`remove-layer` 后跟层名。整层复制会新建图层，`--to-layer` 可以指定新名称 |
| 历史 | `undo` 和 `redo` 作用于当前隔离区。`clear 层名` 清空该层，省略层名则清空当前画面。`stash` 暂存并撤下，`restore` 在空画面上恢复最近一次暂存及其撤回记录 |

### 贴图与批量绘制

贴图可以直接使用已有文件。下面的 PowerShell 示例截取 120 × 80 像素的区域，把返回的图片放大两倍贴在旁边，再移动它；看完后执行最后一行，只移除这张贴图。

```powershell
$shot = cyberhand use screenshot --region 120 80 120 80 | ConvertFrom-Json
$pin = cyberhand use --session $shot.session annotate image $shot.path 280 80 --scale 2 | ConvertFrom-Json
cyberhand use --session $shot.session annotate move 40 20 --id ($pin.data.results[0].id)
cyberhand use --session $shot.session annotate delete ($pin.data.results[0].id)
```

`annotate batch -` 从标准输入读取 JSON 数组，一次最多 256 条编辑，整批校验通过后一起显示。批量贴图在 `data` 中传入 PNG 或 JPEG 的 Base64，解码前的图片文件合计最多 8 MiB。命令行的单张贴图由调用进程读取，服务只收到字节。完整参数见 `cyberhand use annotate --help`。

```json
[
  {"type":"rect","points":[[100,90],[290,160]],"layer":"guide","color":"#1768DD"},
  {"type":"copy","layer":"guide","to_layer":"second","delta":[0,100]}
]
```

### 停止、恢复与作用范围

**批注列表**　`overview` 只列出有笔迹或暂存的会话。隐藏图层里的笔迹仍计入总数。清空画面或删除最后一笔后，若没有暂存，该会话就从列表消失。只要撤回记录还在，就可以用 `cyberhand use --session UUID annotate undo` 找回刚才删除的内容。

**安全停止与恢复**　在 Windows、macOS 与 X11 上，默认的双击 Esc 会撤下该桌面上监听此手势的批注，并暂存持久笔迹；激光和限时笔迹不进入暂存。`cyberhand use annotate overview` 列出服务内的会话 ID、图层及数量，`stash-all` 暂存全部，`restore-all` 只恢复空闲的画面，不覆盖已有笔迹。Wayland 需要合成器提供 layer-shell，且无法全局监听 Esc，请用 `stash-all` 或 Harness 菜单撤下批注。没有合成器的 X11 用疏密条纹表示半透明区域。

**作用范围**　CLI 的 `use`、`agent` 和支持原生工具调用的图像模式 `exec` 共享常驻服务中的画面。主模型和子代理各用自己的会话 UUID，执行模型使用桌面任务 UUID。Harness 在进程内维护独立的画面，可以用 `/annotations` 管理，也可以执行 `chh annotate overview` 或 `chh annotate --session UUID undo`，详见 [Harness 命令行](harness.md#从命令行控制常驻实例)。

**截图与录屏**　屏幕上可见的笔迹和贴图会进入桌面截图、发给模型的画面和屏幕共享，包括其他会话显示的内容。会话隔离限制的是编辑和撤回权限。截取或分享前，可用 `hide 层名` 隐藏一层，或用 `stash` 暂存当前画面。使用系统截图或录屏工具时，请选显示器或屏幕区域。只捕获某个应用窗口时，位于应用上方的独立批注窗口可能不会入画。

**内存与上限**　批注、撤回记录和暂存只保存在内存中。每个隔离区最多 32 层、1024 条笔迹、64 步撤回和 8 次暂存。贴图共享解码后的像素；达到图片预算时，新贴图可以回收本会话最旧的撤回记录，回执中的 `undo_evicted` 给出回收的步数。退出 Harness 或停止常驻服务，会释放对应的全部画面和暂存。

## 多显示器与坐标

`cyberhand use list-displays` 在 `data.displays` 中列出每块屏幕的 `id`、桌面原点 `origin`、像素宽高和主屏标记 `primary`。显示器重新连接或调整布局后，请重新枚举并截图。

`cyberhand use pointer` 在 `data.at` 中返回真实系统指针的全桌面坐标 `[x, y]`；指针位于某块屏幕时，结果还包含该屏的 `display`、`origin`、`width` 和 `height`。`cyberhand use --display ID pointer` 直接读取该屏的局部坐标，指针不在这块屏幕上时报错，不会移动鼠标。两种查询都可以在其他任务占用鼠标时使用，不显示光标、不创建任务，也不影响 `--continue`。

| 调用 | 截图和视频 | 鼠标坐标 |
| --- | --- | --- |
| `use` | 默认截取主屏 | 全桌面物理坐标，允许负坐标和跨屏拖动 |
| `exec` | 默认观察主屏 | 只使用当前画面的局部坐标 |
| `use --display ID` 或 `exec --display ID` | 指定屏幕 | 该屏左上角为 `(0,0)`，指针目标和拖动路径限于该屏 |

整屏截图的 `display` 和 `origin` 描述图片覆盖的屏幕。换算为全桌面坐标时，把原点加到图片坐标上：副屏原点为 `[2560,0]` 时，图中的 `(128,144)` 对应全桌面的 `(2688,144)`。指定 `--display` 时直接使用整屏图中的坐标，无需自己加偏移，也不必乘以系统缩放比例。

```powershell
$screens = (cyberhand use list-displays | ConvertFrom-Json).data.displays
$screen = $screens | Where-Object { -not $_.primary } | Select-Object -First 1
if ($screen) {
    $shot = cyberhand use --display $screen.id screenshot | ConvertFrom-Json
    cyberhand use --session $shot.session --display $screen.id move 128 144
}
```

选屏只对本次调用生效。用 `--session`、`--continue` 或长连接继续操作时，请再次传入 `--display`。坐标落在屏幕之间的空白区域会报错。限定单屏后，滚动前应先把鼠标移到该屏的目标上。键盘输入仍发往系统当前焦点，选屏既不转移焦点，也不隔离应用；无障碍操作按窗口和控件定位，请使用 `--window-id` 或 `--app`。

**Wayland**　优先把逻辑原点为 `(0,0)` 的输出作为主屏，否则使用第一块输出。混合缩放时，建议指定 `--display` 并按截图像素定位，无需自行除以缩放比例。目标坐标落在多块屏幕的像素范围内时，必须用 `--display` 指明目标屏幕；直连虚拟指针时，若换算后的逻辑坐标仍落在多块屏幕上，操作会在发送输入前被拒绝。门户提供 `mapping_id` 时，缩放屏幕上的绝对移动会通过同一份授权连接 EIS，按目标屏幕的输入区域换算坐标。无法确认指针所在的屏幕时，用 `scroll DX DY --at X Y` 指明滚动目标。

**换屏之后**　显示器换位、插拔或改变缩放后，重新运行 `list-displays`。桌面门户的授权绑定在共享时的显示器上，只有能确认原输出和视频流的身份，才能在换位后继续复用授权。若提示重新共享，请重建 `use connect` 连接，或退出并重新启动 Harness。门户授权的完整说明见[在 Wayland 上使用](install.md#在-wayland-上使用)。

**macOS**　`use list-displays` 返回实际图像像素，Retina 屏幕上的系统逻辑点可能只有像素数的一半。截图上的点可以直接用于同屏操作，无需再乘缩放倍数。混合缩放的多屏桌面可用 `--display ID` 固定目标，布局改变后重新枚举。截图和输入需要不同的[系统授权](install.md#macos-权限)。

**X11**　使用 RandR 1.5 枚举显示器。没有显式主屏时，优先选择包含桌面原点的屏幕，再回退到第一块活动屏幕；缺少 RandR 1.5 时，只能把整个 X11 根窗口当作一块屏幕。

## 坐标输入

坐标输入使用当前桌面的鼠标和键盘，每个用户同一时刻只能有一个 CyberHand 坐标操作者。

**Windows、macOS 与 X11**　其他按键或鼠标按钮被按住时，新的输入最多等待 2 秒，超时分别返回 `keyboard_busy` 或 `mouse_button_busy`。等待期间焦点或键盘布局改变会返回 `focus_changed`。遇到这些错误，请等输入释放并核对目标窗口，也可以改用支持后台操作的[无障碍控件](#无障碍输入)。

**Wayland**　CyberHand 不会抓取物理设备，也无法全局检查用户按住的键或按钮。请先松开按键、确认目标窗口，再开始操作。

```text
list-displays             pointer
screenshot [--region X Y WIDTH HEIGHT] [--output 文件 | 文件 | --base64]
move X Y                  click X Y [BUTTON] [--duration-ms MS]
double X Y [BUTTON]       drag X Y X2 Y2 [BUTTON]
stroke --duration-ms MS [--button BUTTON] X Y X Y ...
scroll DX DY [--at X Y]
press KEY [--duration-ms MS]   text "内容"   wait 毫秒
```

`BUTTON` 可以是 `left`（默认）、`middle` 或 `right`。滚动时正数表示向右或向下：`scroll 0 3 --at 800 400` 先把指针移到指定位置，再向下滚动三步；省略 `--at` 时在当前位置滚动。拖动允许跨窗口移动，检测到起始窗口关闭时会松开按钮。

### 组合键与长按

要多选、复制拖动或缩放，在 `click`、`double`、`drag`、`stroke` 或 `scroll` 末尾加上 `--modifiers`，用 `+` 连接不重复的 `ctrl`、`shift`、`alt` 和 `super`。修饰键只在这次手势期间按下。`press` 可以按住单键或组合键 1 至 60,000 毫秒，`click` 可以原地按住鼠标 4 至 60,000 毫秒；应用如何响应长按，取决于系统和控件。

```sh
cyberhand use click 300 420 --modifiers ctrl
cyberhand use drag 300 420 600 180 --modifiers ctrl+shift
cyberhand use scroll 0 -2 --at 600 180 --modifiers ctrl
cyberhand use press shift+end --duration-ms 120
cyberhand use click 600 180 --duration-ms 800
```

### 连续笔画

画一笔或拖动经过多个拐点时，用 `stroke`。下面的命令在画布上沿三角形轮廓拖动一次，回到起点后松开左键。

```sh
cyberhand use stroke --duration-ms 600 100 100 250 100 250 250 100 100
```

一笔可以给出 2 至 2,048 对坐标。设定的时长在相邻点之间均分，每段至少 4 毫秒，整笔最多 60 秒；连续重复同一点，可以在该处停留一段。系统繁忙或等待用户松键时，实际时长可能超过设定值。若绘图应用合并了拐点，可以延长每段时间，再截图核对。用 `--display` 选屏时，所有点都以该屏左上角为原点；跨屏路径若经过显示器之间的空隙，会在落笔前被拒绝。

一次 `stroke` 从按下鼠标到松开只画一笔。中途停止时，CyberHand 会尝试松开鼠标按钮，当前笔画是否保留由绘图应用决定，例如 Windows 画图收到 Esc 时可能取消整条未完成的笔画。绘制多个独立部分时，请分多次调用 `stroke`，每笔完成后再发送下一笔；收到 `user_stop` 后丢弃剩余的笔画。

### 文本输入

输入文本或长按键盘前，先确认当前焦点。执行中检测到系统键盘焦点或布局变化时会中止，已经输入的内容保留。文本中的 CRLF、CR 和 LF 都按一次换行处理。

**Wayland**　焦点和布局检查取决于合成器提供的协议。通过 GNOME、KDE 等桌面的门户模拟键盘时，`text` 只接受可打印的 ASCII 字符（英文、数字、半角标点和空格）、Tab 和换行；含中文等其他字符时，整段文本会在发送按键前被拒绝，请先确认目标编辑器能直接输入英文。支持原生虚拟键盘的合成器使用独立的键盘映射，仍可输入 Unicode 文本。CyberHand 不切换输入法，也不借用剪贴板。

**macOS**　用 `cmd` 或 `super` 表示 Command，`alt` 表示 Option。例如 `cyberhand use press cmd+c`。输入文本时直接发送 Unicode，保留剪贴板内容。

**X11**　按当前 XKB 键组解析按键。输入文本时，CyberHand 在检查焦点和发送每个字符的按键期间短暂独占 X 服务器，其他客户端的请求可能稍有延迟；字符之间会解除独占，应用仍可自行分发已收到的事件。遇到布局中没有的字符，每批临时借用最多 16 个空键码，连续混排时同一批键码最多覆盖 256 个字符，输入完成或取消时恢复。键盘映射由整个 X11 会话共享，某些应用可能来不及读取短时映射。长文本输入后应读回核对；目标支持时，也可以改用无障碍的 `set-value`。

## 无障碍输入

无障碍输入通过 Windows UI Automation、macOS 辅助功能或 Linux AT-SPI 直接操作控件。不同任务可以并行，且不会退化为坐标点击。请优先用 `--window-id` 或 `--app` 限定观察范围。

```powershell
cyberhand use --input accessibility list-windows
$tree = cyberhand use --input accessibility --window-id $windowId snapshot | ConvertFrom-Json
$tree.data
cyberhand use --input accessibility --session $tree.session check $ref
cyberhand exec --input accessibility --window-id $windowId "查看复选框是否已勾选"
```

从 `data.windows` 中选出窗口的 `id`，再从快照的 `data.nodes` 中选出控件完整的 `ref_id`，分别代入上例的 `$windowId` 和 `$ref`。窗口 ID 应原样传回，应用或桌面重启后需要重新枚举。未指定选择器时，快照读取前台窗口。控件动作始终回到快照所属的窗口，无法确认身份时报错。快照的 `truncated` 为真时，返回的控件树并不完整。

`find` 用来缩小范围：`--role` 精确匹配角色，`--name` 匹配名称中的文字，`--focused` 限定当前有焦点的控件，至少指定一个条件，匹配时忽略大小写。每次成功的 `snapshot` 或 `find` 都会替换同一任务的上一批引用，即使匹配结果为空。`read REF` 从应用重新读取单个控件并返回 `data.node`，同时保留同批引用。快照中的文本值最多返回 1,024 字节，单独读取最多 65,536 字节；`value_truncated` 为真时，返回的只是开头一段。

```powershell
$scope = @("use", "--input", "accessibility", "--window-id", $windowId)
$result = cyberhand @scope find --role textfield --focused | ConvertFrom-Json
if ($result.data.nodes.Count -eq 1 -and $result.data.nodes[0].ref_id) {
    cyberhand @scope --session $result.session read $result.data.nodes[0].ref_id
}
```

| 动作 | 说明 |
| --- | --- |
| `focus REF` | 把键盘焦点移到前台窗口内可聚焦的控件。与坐标输入共用输入锁，不会把后台窗口带到前台；检测到按键或鼠标按钮按下时拒绝切换焦点。Linux 需要能核验输入状态的 X11 会话 |
| `select REF` | 通过应用的原生选择接口选择列表项。单选时替换原项，多选时保留已有选项，已选中的项可以重复选择 |
| `set-value REF 文本` | 写入控件的值，可接受的内容由目标控件决定 |
| `scroll REF down 3` | 按方向和步数滚动控件 |
| `click`、`toggle`、`check`、`uncheck`、`expand`、`collapse`、`scroll-to` | 后跟 `REF`，对控件执行同名操作 |

无障碍委托每轮通过所选的 HTTP 协议发送新的文字控件树，无需图片，因此不能指定 `--vision`。任务目录中的 `.refs` 文件只记录最新快照的原生身份和校验信息，不保存控件树、屏幕坐标或输入文本。应用报告为密码的控件会隐藏名称和值。

## Agent 光标与平滑移动

<p align="center">
  <img src="cursors.png" width="560" alt="浅色与深色背景上的黑色坐标光标，以及蓝、绿、橙三色无障碍光标">
</p>

**Windows、macOS 与 X11**　独立 CLI 使用黑色坐标光标，它跟随系统指针，结束时恢复原指针；Harness 默认在坐标操作中绘制[流光主光标](harness.md#快捷键与外观)。无障碍光标按任务自动分色，只在控件有位置信息时显示：普通按钮指向中心，复选框和单选按钮优先指向可见的方框或圆点；Windows 原生按钮会按布局识别右侧的标记，Linux 则按常见的左侧布局估算。用 `--cursor-color '#BA4871'` 可以为任务指定并记住颜色。

**Windows 置顶窗口**　坐标光标遇到遮挡时，会尝试在当前桌面重新置顶，不抢走前台焦点。切换到其他输入桌面、无法跟踪位置或不能确认光标可见时，CyberHand 会交回系统指针。回到原桌面并确认可见后恢复装饰。UAC 使用安全桌面时由 Windows 显示指针，CyberHand 不会在安全桌面上绘制。

**Wayland**　使用系统指针。结果中的 `cursor: false` 表示没有额外绘制 Agent 光标，系统指针仍然可见，`--no-cursor` 也不会隐藏它。要求强制显示浮层的 `cursor.required: true` 会阻止任务在 Wayland 上开始。

**显示内容**　`use` 默认显示光标和名称，Agent、Harness 与 `exec` 默认还显示标题和实时摘要。`--cursor-detail pointer|name|title|summary` 可分别选择仅指针、名称、标题或摘要。直接操作时标题取自本地任务类别，输入文字的自动摘要只显示字符数。共享屏幕时可在 [`config.json`](configuration.md#configjson) 中指定 `cursor.detail` 为 `"name"` 隐去标题和摘要。把 `cursor.required` 设为 `true` 后，光标始终启用，并拒绝 `--no-cursor`。

**实时变化**　模型任务的标题会随自动命名或 `/rename` 更新。操作时显示当前手势或[模型提供的简短说明](agent-and-exec.md#会话标题)，空闲时显示思考、工具调用、压缩或重试等阶段。仅文字对话不会额外创建光标。Rust 宿主可以用 `Computer::begin_labeled` 绑定独立的 `cursor::Labels`，之后更新文字不需要重新获取输入权限。Harness 的动作名称随界面语言变化，独立 `agent` 和 `exec` 使用英文。Rust 宿主可用 `cursor::Labels::new(cursor::Language::English)` 选择英文，手动名称和标题会保留原文。

**跨工具接续**　在 Harness 和 `cyberhand agent` 中，坐标光标首次显示后，同一次任务里的 `computer_use`、`computer_exec` 和子代理会接续使用它。等待模型回复时，光标跟随你的鼠标，其他坐标操作者仍需等待。任务结束、停止或主动等你回答问题时，空闲的坐标光标会让出控制权，下次坐标操作再重新显示；固定会话不会在两次任务之间占用鼠标。

**短暂停留**　普通无障碍操作结束后，光标会在目标旁停留约 650 毫秒，同一任务的新操作会替换上一个短时标记。`use connect` 会保留位置明确的目标光标，直到它被替换、隐藏、停止或断开。单次 CLI 用一个短时辅助进程完成这段显示，辅助进程随后自行退出；常驻和嵌入模式直接在进程内绘制。

**截图时隐身**　截图会排除当前的坐标光标。X11 采集像素时短暂隐藏浮层，读完立即恢复。没有桌面合成器时，若 X Composite 扩展可用，长连接会为指针下的一个窗口保留被遮挡的画面；缺少该扩展的裸 X11 桌面需要等应用重绘，立即截图可能看到尚未刷新的区域。

### 平滑移动

独立 CLI 默认即时定位。在 `config.json` 中设置 `{"cursor":{"smooth":true}}` 开启平滑移动，或给 `use`、`exec`、`agent` 加上 `--smooth` 或 `--smooth=false` 覆盖本次设置，例如 `cyberhand use --smooth click 500 300`。常驻模式和 `use connect` 也按每次请求选择。Harness 默认平滑移动鼠标，开关见 [Harness 的外观设置](harness.md#快捷键与外观)。

平滑移动会在点击、指定位置的滚动、拖拽和落笔之前移动真实的鼠标，途中可能触发悬停；到位后才按下按键，拖拽与画笔本身的路径和时长不变。微小校正、起点未知、路径跨越屏幕间隙或起点在指定屏幕之外时直接定位。Wayland 多屏需要先选屏才能平滑移动。无障碍操作不受影响。

## 安全停止与人工接管

CLI、内置 Agent 和 Harness 都遵循本节的停止规则。

### 鼠标位置变化

移动鼠标不会叫停任务。需要接手时，请用下方的[停止方式](#停止方式)。如果只是在 Agent 思考期间用了一下鼠标，下一次截图或坐标操作可能附带 `pointer_notice`。先读操作结果，再决定是否需要重新观察，避免重复已经完成的点击。

| 回执中的 `kind` | 发生了什么 | 接下来怎么做 |
| --- | --- | --- |
| `moved` | 指针在操作之外移动过。位置稳定、焦点未变时，明确指定目标的动作仍可完成 | 核对目标。不带坐标的滚动会因落点变化返回 `pointer_moved`，可用 `scroll DX DY --at X Y` 指明滚动区域 |
| `moving` | 再次采样时仍在移动，或平滑移动、拖动、滚动途中偏离轨迹，返回 `pointer_busy` | 等指针稳定，再检查已产生的效果。拖动中会尝试松开按钮 |
| `focus_changed` | 指针位置和键盘目标都变了，本次输入被拒绝 | 重新确认当前窗口和输入框 |
| `target_missed` | 未能确认指定落点，返回 `pointer_unreachable` | 比较 `target` 和 `actual`，检查显示器和应用对鼠标活动范围的限制 |
| `unverified` | Wayland 合成器没有提供独立的指针位置 | 用当前画面核对结果，不能把已发送的坐标当作实际落点 |

`space` 固定为 `desktop`。`previous`、`actual` 和 `target` 分别表示上次位置、检测到变化时的位置和指定的目标，无法取得或不适用的字段会省略。即使指定了 `--display`，这里也使用全桌面物理像素，便于发现指针跨屏。成功的定点动作可能已经把鼠标移到新位置，需要查询当前位置时用 `use pointer`。

跨命令比较需用 `--session UUID` 或 `--continue` 复用桌面任务。各会话独立，单独查询 `pointer` 不会消费提示。系统只比较观测点，无法确定是谁移动了鼠标，也可能看不到两次采样间移走又回到原位的动作。无障碍操作不依赖这些检查。

### 停止方式

| 桌面环境 | 如何停止 |
| --- | --- |
| Windows、macOS 与 X11 | 默认**双击 Esc**：按下 Esc，松开，再按一次，两次按下的间隔不超过 400 毫秒 |
| Wayland | 在桌面门户中停止共享；在 Harness 中点击停止按钮或输入 `/stop`；在命令行按 Ctrl+C 中断当前进程 |

在 Windows、macOS 与 X11 上，单击、长按引起的自动重复、同时按下多个键或中途按了别的键都不算双击，移动鼠标也不会停止任务。Wayland 无法全局监听按键，停止快捷键只适用于 Windows、macOS 与 X11；在 Wayland 上取消授权或撤销共享会产生 `user_stop`，Ctrl+C 则直接中断 CLI。

**只忽略自己的按键**　CyberHand 只排除自己发出的按键，远程控制、无障碍键盘和其他软件发送的按键都能触发停止。macOS 核对 Quartz 事件的来源标记。Windows 核对注入标志和 CyberHand 的输入标记。X11 的坐标任务核对本连接的 XTEST 请求序号，并发的无障碍任务则通过 XFixes 检查 CyberHand 的按键标记和输入设备。标记缺失或来源不明时，一律按普通输入处理。

**一起停止**　同一桌面上监听相同快捷键的任务会一起停止。即使新任务恰好在 CyberHand 长按某个键期间启动，它也能响应停止快捷键；用户或其他软件按住的键仍参与组合键判断。

**批注随之撤下**　可见的[屏幕批注](#屏幕批注)在绘制命令退出后仍监听停止手势。停止会暂存持久笔迹，只有用户主动恢复时才重新显示；Harness 的 `/force-stop` 也会暂存批注。

### 自定义快捷键

在 [`config.json`](configuration.md#configjson) 顶层用 `stop.keys` 设置按顺序逐个按下的键，例如 `["f8", "f9", "f8"]`；默认值为 `{"stop":{"keys":["esc","esc"],"interval_ms":400}}`。支持 1 至 32 个键，键名沿用 `press` 的单键写法。正整数 `stop.interval_ms` 限定每两个相邻按下事件的间隔；超时后，当前按键可以作为新序列的第一键。

### 监听范围

普通 `use` 命令在执行键鼠动作、等待或访问无障碍控件（包括 `find` 和 `read`）期间监听快捷键；单独的 `list-displays`、`pointer`、`screenshot`、`list-windows` 和 `snapshot` 不开启监听。`use connect` 保留光标期间持续监听，双击可以跨越命令边界，但仍须满足时间间隔。`exec` 在整个操作循环中监听，包括等待模型回复的时候。`agent` 与 Harness 的监听范围见下表。监听期间，前台应用仍会收到这些按键。

### 停止之后

停止时，CyberHand 尝试松开自己按下的键和鼠标按钮，返回 `status: handoff`、`reason: user_stop` 和 `message`。若松键、松开按钮、恢复临时键位、清理光标或写入日志失败，`cleanup_errors` 会附上原因，停止状态依然有效。

**已经发出的输入无法撤回。** 最后一个动作可能只完成了一部分，已交给应用的输入和已发出的网络数据都无法收回。`exec` 会取消排队中的记忆写入，在提交前检测到停止时回滚事务；已进入提交阶段的写入可能完成，写入线程会持有会话锁直到操作结束。收到 `user_stop` 后，请停止整个操作序列，包括后续截图，清空待执行队列，等用户明确允许后再继续，不要自动重放。

| 模式 | 监听与收尾 |
| --- | --- |
| `use` | 直接返回停止信息，不调用模型 |
| [`run`](run.md#停止与资源限制) | 首次尝试调用桌面工具后持续监听，接管时结束整个脚本。正在执行的 `computer_exec` 随之停止，不再请求执行模型收尾。`executed` 保留已确认完成的操作数，`partial` 提示可能还有部分影响 |
| `use connect` | 输出带 `reason=user_stop` 的最终结果，丢弃预读的命令并结束连接；等待输入时也可能主动输出。常驻服务继续运行 |
| 独立 `exec` | 先结束操作和画面发送，释放桌面和光标，再向原执行模型请求文字说明：HTTP 模式发起新的纯文字请求，实时模式只复用可以安全发送的连接；JPEG 上传若被中途打断，直接放弃连接，避免收尾时继续发送旧画面。收尾阶段不执行工具、桌面动作或记忆操作。说明单独放在 `report`，最多等待 10 秒；超时或无法取得说明时，`report_error` 分别为 `timeout` 或 `unavailable` |
| Rust 宿主中的 `exec` | 给 `Request::run` 传入 `StopRecipient::MainAgent`，停止信息只返回宿主，由宿主交给主模型，不再向执行模型请求收尾 |
| `agent` | 从主模型或任一子代理首次取得桌面控制权起持续监听，包括两次桌面调用之间等待推理的时间。停止会结束整组任务，只请主模型做一次无工具的文字收尾，最多等待 10 秒；结果为 `completed=false`，说明放在 `message` 中，收尾失败仍返回停止信息。只使用文件或网络的任务可以用 Ctrl+C 中断进程 |
| Harness | 从交互任务开始时监听，覆盖等待模型、后台任务、播报和提问。停止后先释放输入、取消后台任务，主模型最多用 10 秒收尾；期间可以编辑下一条草稿，不会自动提交，也不会恢复旧任务 |

用实体键盘核对默认快捷键的方法见[自动化与实机测试](benchmarks.md#自动化与实机测试)。

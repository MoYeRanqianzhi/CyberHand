# 内置 Agent 与任务委托

> 凡治众如治寡，分数是也。
> ——《孙子兵法》

`cyberhand use` 逐条执行调用方给出的动作，无需模型。接入模型之后，CyberHand 另有两种用法：`exec` 把一项桌面任务交给执行模型，遇到需要判断的事项再交还调用方；`agent` 运行内置 Agent，由主模型自行规划，调用文件、Shell、桌面、网页与 MCP 工具，必要时分派子代理分头工作。桌面浮窗 [Harness](harness.md) 运行的也是这套内置 Agent。

- [两种模式](#两种模式)
- [委托与交接](#委托与交接)
- [内置 Agent](#内置-agent)
- [停止与收尾](#停止与收尾)
- [数据边界](#数据边界)
- [自建 Agent 循环](#自建-agent-循环)

## 两种模式

| 对比 | `exec` 委托执行 | `agent` 内置 Agent |
| --- | --- | --- |
| 入口 | `cyberhand exec "找出当前文档的交付日期"` | `cyberhand agent "核对未发货数量并生成报告" "@订单.csv"`，或在 Harness 中发送任务 |
| 谁来规划 | 调用方给出目标并决定下一步。执行模型只负责操作桌面，完成时报告 `done`，需要判断时返回 `handoff` | 主模型自行拆解任务、选择工具、分派子代理并核验结果，最后调用 `handoff` 工具结束 |
| 所用模型 | `--model` 或 `exec.model`。需要文本输入和输出；HTTP 模式还需工具调用，坐标操作需图片输入，或在 Skydive 下支持视频输入 | `--model` 或 `agent.model`。需要文字输入、文字输出和工具调用，省略时不借用 `exec.model` |
| 观察桌面 | 按 `--vision` 自动发送截图、持续 JPEG 或 Skydive 视频；无障碍模式发送文字控件树 | 主模型按需调用 `computer_use` 亲自观察和操作，或用 `computer_exec` 再委托给执行模型 |
| 可用工具 | 桌面动作、任务笔记与交接；支持原生工具调用的图像模式还能批注屏幕 | 文件、Shell、桌面、批注、子代理、网页搜索与抓取、MCP 和 Skill |
| 状态保存 | `sessions/<UUID>.jsonl` 记录操作，`sessions/<UUID>.sqlite` 保存任务笔记 | 主会话在 `agent/sessions/`，子任务在 `agent/children/sessions/`，每个主会话另有持久工作目录 |

两者都可以用 `--speed` 选择[推理速度](configuration.md#推理速度)，用 `--effort` 选择推理强度。模型声明支持 `none` 时，可用 `--effort none` 关闭思考。若主代理已开启持续模式，同时传入 `--persistent=false`。省略强度时依次取同一模型的 `exec.effort` 或 `agent.effort`，再取模型的 `default_effort`，完整规则见[选择模型与推理强度](configuration.md#选择模型与推理强度)。`agent` 与 HTTP 模式的 `exec` 复用同一套模型与工具循环，各自定义工具和上下文，也共用同一套[暂时性故障重试](#暂时性故障重试)策略。

## 委托与交接

`exec` 把一个目标交给执行模型。模型在桌面上观察、操作，直到报告完成，或把需要判断的事项交回。调用方据此决定读图核对、亲自接手，还是继续委托。

### 交接与结果

下面的 PowerShell 示例委托一项查找任务，收到普通交接后在同一任务中截图。

```powershell
$result = cyberhand exec "在当前文档中找到交付日期，遇到需要判断的内容就交接" | ConvertFrom-Json
if ($result.reason -eq "user_stop") {
    $result
    return
}
if ($result.status -eq "handoff") {
    cyberhand use --session $result.session screenshot
}
```

普通交接之后，调用方可以读图并完成需要判断的步骤，再运行 `cyberhand exec --session <UUID> "继续核对交付日期"` 接着委托。**收到 `user_stop` 时，停止整个操作序列，包括后续截图，等待用户允许后再继续。**

每个桌面请求向标准输出写一行 JSON，先看 `status` 再决定后续操作。创建或恢复任务后，结果包含 `session`、`input` 和 `cursor`；`pointer` 和 `list-displays` 直接返回观察结果，既不创建也不恢复任务。

| 状态 | 含义 |
| --- | --- |
| `ok` | 直接操作完成 |
| `done` | 执行模型报告任务完成 |
| `handoff` | 退出码为 0。先检查 `reason`，遇到 `user_stop` 立即停止；其他交接根据 `message` 判断需要处理的事项 |
| `error` | 失败，退出码非零。部分动作可能已经送达，先检查当前状态，再决定是否重试 |

委托结果还会报告 `model`、`transport`、`actions` 和 `frames`，HTTP 委托另有 `api` 和实际指定的 `effort`、`speed`。发生上下文压缩时，`compactions` 给出本次委托成功保存的摘要次数。服务返回用量时，`usage` 汇总本次委托的模型用量，包括生成摘要和停止说明的请求；其中 `input_tokens` 已包含缓存命中的 `cached_input_tokens`，无需相加。

需要任务的操作默认新建独立会话。跨调用操作同一任务时，优先显式传递返回的 UUID。

- **`--session <UUID>`**　恢复指定任务。没有命令行选择器时，也可以用环境变量 `CYBERHAND_SESSION` 指定。
- **`--continue`**　恢复当前调用方对话的最近任务；没有识别到调用方对话时，按当前目录查找。已识别对话却没有匹配记录时会报错，以免误接其他 Agent 的任务。
- **识别调用方**　依次检查 `CODEX_THREAD_ID`、`CODEX_SESSION_ID`、`PI_SESSION_ID`、`OPENCODE_SESSION_ID`、`CLAUDE_CODE_SESSION_ID`、`GEMINI_SESSION_ID` 和 `DSH_SESSION_ID`，只有调用方确实传入这些变量时才能识别。嵌套启动多个 Agent 时，若继承了其他会话的标识，请改用明确的 `--session UUID`。
- **单一写入者**　同一任务同时只允许一个写入者。恢复时按本次参数和配置选择模型，之前的模型记录不会覆盖当前选择。

### 观察方式与画面传输

`exec` 默认观察主屏，可用 `--display ID` 换成其他屏幕；执行模型只使用当前画面的局部坐标，详见[多显示器与坐标](desktop-control.md#多显示器与坐标)。画面如何送达由 `--vision` 决定，它优先于 `exec.vision`：

| `exec --vision` | 画面如何发送 |
| --- | --- |
| `continuous`（默认） | 支持 Skydive 时以 WebRTC 发送 H.264 单向屏幕视频，目标 15 FPS；否则持续采集 JPEG，目标 5 FPS |
| `single` | 每轮自动发送一张新截图。同一轮可以执行多条动作 |
| `on-demand` | 首轮不发图。模型请求截图后，只在下一轮附一张图 |

使用 `--input accessibility` 并以 `--window-id` 或 `--app` 选定窗口时，每轮通过所选 HTTP 协议发送新的文字控件树，无需图片，也不能指定 `--vision`，见[无障碍输入](desktop-control.md#无障碍输入)。Skydive 与实时 JPEG 暂不接收推理强度设置。`exec` 内部的画面观察不会写入截图目录。

**Skydive 视频**　支持 Skydive 的部署应在模型中设置 `"supports_skydive": true`、包含 `"video"` 的 `input` 和完整的 `skydive_url`，CLI 无法覆盖这项能力。连接失败会直接报错，以免把画面自动转发到其他服务。大帧的 RTP 包分批发送，降低密集画面瞬间填满接收缓冲区的风险；发完当前帧才采集下一帧，不积压过期画面。大帧传输或编码较慢时，实际帧率会低于目标值。所选屏幕的尺寸上限见[运行环境要求](install.md#运行环境要求)，Wayland 下的取帧方式见[在 Wayland 上使用](install.md#在-wayland-上使用)。

同一 Skydive 连接内，重复的命令 ID 复用已有回执，回执按顺序拆成最多 64 KiB 的事件。去重记录达到 65,536 条，或按命令 ID 和序列化回执计算达到 8 MiB 时，当前委托返回 `handoff`。开始新的连接前，请先核对进度。

**持续 JPEG**　在模型配置中设置 `jpeg_stream_url`，即可接入兼容 Realtime 文本输出和 `input_image` 的 WebSocket 服务，模型回复期间仍持续发送新帧。使用普通 HTTP 时，每轮只发送动作结束后采集的最新 JPEG，跳过未发送的中间帧。三种 HTTP [接口协议](configuration.md#接口协议)均支持 JSON 和 SSE 响应；只有完整的函数调用才能触发操作，模型的普通文字不会被执行。

实时 JPEG 服务须先发送带 `response.id` 的 `response.created`，随后文字增量的 `response_id` 和结束事件的 `response.id` 都必须与之匹配，迟到或交错的响应会中止委托。连续 120 秒没有模型进展也会超时，上传画面和连接保活都不会延长等待时间。

**旧版配置**　原有 `config.json` 中的 `default` 和内联 `models` 仍可使用。旧版 Chat 的完整 `image_url` 和实时 JPEG 继续接收 JSON 动作行，完整的一行可以提前执行。不要同时设置 `default` 和 `exec.model`。

### 任务记忆

执行模型可以按需在当前任务中记下跨页面的信息、计划和进度。首次使用记忆工具时，CyberHand 在配置目录中打开 `sessions/<UUID>.sqlite`，与操作记录 `sessions/<UUID>.jsonl` 分开保存。恢复任务时只自动提供根目录的第一页，正文由模型按需读取。新任务不会继承其他任务的笔记，`use` 也不会打开记忆数据库。

下列工具供执行模型调用。路径指向数据库里的文本笔记，区分大小写，以 `/` 分隔，根目录写作 `.`。目录名末尾的 `/` 可以保留，例如 `read` 列出的 `orders/` 可直接传给 `move`。这些工具不会访问同名的本机文件。

| 工具 | 参数和行为 |
|---|---|
| `read` | 用 `path` 读取笔记或列出一层目录。每页最多 2,048 个 Unicode 字符或 32 个目录项 |
| `write` | 用 `path` 和 `content` 创建或覆盖笔记，自动形成父目录。每篇正文上限为 256 KiB |
| `edit` | 在 `path` 中将唯一匹配的 `old_text` 替换为 `new_text`，按字面匹配 |
| `glob` | 用 `pattern` 匹配路径。例如 `*.md` 只查根目录，`**/*.md` 同时查子目录 |
| `grep` | 用 `pattern` 正则按行查正文。可用 `glob` 限定路径，返回路径、从 1 开始的行号、摘录及其字符偏移 |
| `move` | 用 `from` 和 `to` 移动或重命名笔记或目录。目标已存在时保留原内容并报错 |
| `delete` | 删除 `path` 指定的笔记。删除整个目录须提供 `recursive=true` |
| `handoff` | 结束执行并在 `text` 中说明结果。`completed=true` 对应 CLI 状态 `done`，`false` 对应 `handoff`，由调用方决定下一步 |

`read`、`glob` 和 `grep` 的结果带有 `next_offset`。还有下一页时，用相同参数并把该值作为 `offset` 传入；目录和检索按结果条数计，正文按字符计。例如要查某批笔记里的发票，可先用 `grep` 传入 `{"pattern":"发票","glob":"orders/**/*.md"}`，再把命中项的 `path` 和 `offset` 交给 `read` 查看上下文。

**Skydive 中的记忆**　Skydive 使用原生结束命令。CyberHand 约定用 `computer.label` 的 `@memory ` 前缀传递一条 JSON 记忆请求，结果通过命令回执和 `computer.inspect` 返回，键盘输入不会触发记忆调用。该约定已通过本地回环测试，接入真实服务时还需确认模型能发送标签并读取回执。

### 同一轮调用多个工具

Chat、Responses 和 Anthropic 协议都支持一轮返回多个原生函数调用。每轮最多接受 64 个调用，`exec` 最多同时调度 4 个，结果按模型给出的顺序返回。流式响应必须完整结束才会执行原生调用；重复的调用 ID、无法确定归属的分片或不完整的参数，都会使整轮原生调用失效。

- **桌面与记忆**　`computer` 可以和独立的记忆操作同时执行。同一目标的桌面操作按顺序执行；不同任务仍可并行操作各自的无障碍目标，物理输入和焦点变更共用输入锁。
- **笔记读写**　只读查询可以并发。修改笔记时，与同一路径、父子目录或移动前后路径相关的操作按顺序执行，`glob`、`grep` 和根目录列表会等待之前的写入。不同路径可以独立调度，SQLite 写事务仍逐个执行。
- **动作批次**　每次 `computer` 调用接受 1 至 32 个有序动作。需要根据中间结果作决定时，先等下一轮观察。按需截图可以跟在操作之后，同轮最多请求一张，后续桌面动作须等到新画面；图片只发送一次，同轮其他工具的结果仍然保留。验证完成后单独调用 `handoff`，排在它之后的调用不会执行。
- **两种“移动”**　移动笔记用 `move(from, to)`，移动鼠标用 `computer` 的 `{"actions":[{"type":"move","at":[x,y]}]}`。记忆操作和 `screenshot` 请求不计入桌面动作数。

执行前会检查同一轮桌面动作的格式、坐标、按键或当前控件引用。任何一批动作未通过检查，本轮桌面动作都不执行，独立的记忆操作仍可执行。模型会收到 `executed: 0` 和纠正提示，单个动作的问题会标出从零开始的数组下标。连续三轮出现被拒绝的 `computer` 调用时，`exec` 返回 `handoff`。

使用原生函数调用时，键鼠被占用或焦点变化会反馈给执行模型。确认已释放自身输入后，模型可以在下一轮重新观察，再决定如何继续；同轮排队的后续坐标操作会被跳过并返回 `skipped_after_input_failure`，仍可请求截图。CyberHand 不会自动重放失败的手势。

使用原生工具时，普通文字回复既不能执行动作，也不能确认完成。遗漏调用时会保留已有回执，最多提示模型两次；连续三轮仍未调用工具则返回错误。

### 长任务与上下文压缩

`exec` 每轮推理都在请求末尾的 `<runtime>` 中提供本地时间、轮次、耗时、当前上下文估算和本次委托的累计用量。配置了 `context_window` 时还会给出占用百分比，已知各类用量的单价时会估算费用。重试不增加轮次，压缩不清零用量。通过 `--session` 恢复，或由主模型调用 `computer_exec` 时，轮次和费用按本次委托重新计算。

即使本轮没有请求截图，执行模型也能看到这些状态。状态随当前画面或控件树一起替换，不改写系统提示和历史前缀，也不写入会话日志或摘要请求。实时 JPEG 只在触发推理的帧上附带状态。Skydive 由服务端管理上下文，CyberHand 随新命令的回执提供时间、已配置的窗口大小和服务端可选的帧级用量；帧级用量不能用来推算当前上下文占比或累计费用。

HTTP 模式按模型的 `context_window` 自动压缩，建议填入实际部署的窗口大小；未声明时，CyberHand 用 65,536 token 做本地估算。每轮根据最近一次请求的用量和新增内容估算，不累加历次账单。通常为回答预留 16,384 token，压缩时尽量保留最近约 20,000 token；小窗口会把这两项分别限制在窗口的四分之一和三分之一以内，并另外为当前观察留出空间。

接近上限时，CyberHand 把上一份摘要和更早的文字事件发给同一模型，更新摘要。摘要请求不带工具和画面，可能产生额外费用。当前指令保留原文；切分时，同一轮的全部原生工具调用、桌面动作和回执放在一起，之后按观察模式重新获取控件树或画面。模型摘要可能遗漏细节，关键数据可以写进[任务笔记](#任务记忆)。

服务明确报告超窗，或在接近窗口上限时提前截断输出，且本次推理尚未执行动作时，CyberHand 可以压缩后再请求一次。实时 JPEG 和 Skydive 的在线上下文由服务端管理；重新连接时，本地优先传入原始目标、最近摘要、尚未压缩的用户修正和异常记录，再用剩余空间补上最近的操作。必要信息放不下时会报错。

### 暂时性故障重试

`exec` 的 HTTP 推理、内置 Agent 和摘要生成共用一套重试策略。遇到暂时性网络故障、限流或服务过载时，每次推理在初次请求之后最多重试 10 次：前三次立即重试，此后依次等待约 1、2、4、8、16、32 和 60 秒。服务要求等待更久时遵守其下限，要求超过 60 秒则直接报错。停止任务可以打断等待。

凭据错误、额度耗尽和不合法的工具参数不会触发自动重试。自定义 HTTP 接口在半行指令处断开时，`exec` 会丢弃残片并重试。一旦操作可能已经送达桌面，或已调用记忆工具，整轮都不会自动重放。手动 `/retry` 与 `/continue` 一样，都从停止的会话继续。

### 会话标题

新建的主会话和独立 `exec` 任务在第一次 HTTP 推理成功后，会向同一模型单独请求一次标题。请求沿用会话标识、系统指令、首条用户输入及本地工具定义，便于服务商复用缓存。首条输入里的附件和原声也可能再次发送。命名不带本轮桌面观察、时钟或服务端搜索，返回内容不能执行工具。子代理、委派的桌面任务和实时连接不另发命名请求。

命名可能产生额外费用。命名指令和结果不进入主对话，也不占用主任务的轮数或重试次数。CLI 释放桌面后，最多再等 3 秒。结果有标题时返回 `title`，已取得的命名用量单列为 `title_usage`。Harness 可在首轮结束后继续等待标题。暂时没有标题时，界面优先显示从首条请求本地提取的短标题。请避免在可见标题中使用敏感内容。

Harness 的 `/rename 新标题` 随时可改当前会话名，手动修改优先。主会话的显示名称单独保存在 `agent/session_index.jsonl`，独立桌面任务使用根目录的 `session_index.jsonl`。这两个索引不参与对话重放，单独复制会话日志仍可恢复消息和录音。

### 会话文件

每个任务在配置目录中有一份 `sessions/<UUID>.jsonl`。新文件的首行包含 `version: 2`、任务 ID、创建时间、调用方和工作目录，其后每行是一个事件：

- `id` 是该行在原始 UTF-8 文件中的字节偏移，`timestamp_ms` 是 Unix 毫秒时间戳。
- `role` 和 `text` 记录事件类型和文字，`details` 可以包含模型、用量和调用关联信息。
- 原生工具的 `assistant` 和 `tool` 事件通过本地 `details.call_id` 配对。同一轮有多个调用时，各条 `assistant` 记录共享 `details.batch_id`，只有第一条记录用量。
- 开始执行前先写入整组调用意图，动作和回执按实际完成顺序追加。恢复时，缺少回执的调用会标记为结果不确定。

会话按单条时间线追加，手动改写内容或转换换行符都会使偏移失效。

压缩只追加 `compaction` 事件，原始记录仍留在磁盘上。恢复时使用初始目标、最新摘要、从 `details.first_kept_id` 开始保留的事件，以及摘要之后追加的事件；边界指向摘要自身时，表示摘要之前没有需要保留的事件。恢复不会执行日志里的动作；上次委托缺少最终回执时，模型会先收到核对结果的提醒。

只支持 v2 日志。会话列表和 `--continue` 会跳过版本不符的日志，显式指定其 ID 则会报错。读取事件时会核对 `id` 与实际字节位置，事件缺少 ID、位置错误或中段 JSON 损坏时都会报错。如果最后一个完整事件只缺换行，下一次打开时会补齐；若写入中断留下半条 JSON，会先把残片另存为同目录的 `.partial` 文件，再记录这次中断。

压缩减少的是发给模型的内容，磁盘日志仍会增长。`exec` 恢复时会顺序校验日志，超过 64 KiB 的事件流先在内存中建立临时偏移索引，再加载保留范围内的事件。`use` 的普通动作只检查文件头尾，需要显示标题时才另外查找初始目标。

## 内置 Agent

`agent` 每次处理一条用户请求。主模型看过环境与工具之后自行决定做法：纯文字任务无需观察桌面；涉及屏幕时，可以亲自操作，也可以委托执行模型，或者分派子代理分头处理。

### 模型、工作目录与权限

在 [models.json](configuration.md#modelsjson) 配置渠道和模型后，用 `cyberhand models` 找到支持文字输入、文字输出和工具调用的模型。用 `--model` 或 `config.json` 中的 `agent.model` 指定主模型，省略时不会借用 `exec.model`。推理强度依次取 `--effort`、同一模型的 `agent.effort` 和模型的 `default_effort`。

可用 `cyberhand agent --ultrahand "检查实现并独立复核测试覆盖"` 鼓励主代理并行分派适合独立完成的工作。是否分派由主代理判断。开启后仍可单独指定 `--effort`，`max_subagents` 为零时不提示分派。Harness 提供工作流工具时也会提示主代理按需使用，子代理自身不会重复收到这项提示。

**持续模式**适合需要多轮执行、检查和修正的任务。确认部署支持 [Responses 持续推理](https://developers.openai.com/api/docs/guides/persistent-reasoning) 后，在模型定义中加入 `"supports_persistent": true`，再运行 `cyberhand agent --persistent "完成迁移并验证结果"`。若已配置 `agent.persistent`，可用 `--persistent=false` 单次关闭。切换到未声明能力的模型时，已保存的偏好暂停生效，显式要求开启会报错。

每条新用户请求最多 24 小时，任务完成即可提前结束。主模型通过托管时钟掌握剩余时间，工具调用、重试和压缩共用原截止时间。网关未返回截止时间时，CyberHand 会在执行本地工具前报错。持续模式可能增加模型用量。它可与 Ultrahand 组合使用，保留普通思考等级供关闭后恢复。子代理、`exec`、摘要与停止报告仍按常规方式运行，单个工具原有的超时与停止操作依然有效。

```sh
cyberhand agent --model local/vision --no-shell "核对订单金额" "@订单 明细.csv"
cyberhand agent --model local/vision --no-shell --continue --output report.md "把差异整理成 Markdown 报告"
```

**工作目录**　每个主会话分配一个持久工作目录，默认位于 `~/.cyberhand/agent/workspaces/<主会话 UUID>/`，设置 `CYBERHAND_HOME` 可以更换存储根目录。目录在文件工具、Shell 或 MCP 首次需要时创建。子代理与主模型共享文件，恢复会话沿用原目录。CLI 返回的 `workspace` 是该目录的绝对路径，`files` 列出模型在交接时指定的成果文件。启动目录用于解析相对附件路径和匹配 `--continue`。

**文件权限**　**文件工具默认使用 `agent.file_access: "full"`。** `read`、`write` 和 `edit` 可以访问当前用户有权操作的普通文件，包括其他目录中的文件。相对路径从会话工作目录解析，写入时父目录须已存在。内置 Skill 和 CyberHand 管理的会话日志只读。

在 `config.json` 中设置 `{"agent":{"file_access":"workspace"}}`，可以把文件工具、Show 文件和普通交付限制在会话工作目录内。此时 `read` 仍能读取自己的会话日志、自己直接创建的子代理日志、列出的 Skill 及其同目录资源。该设置对子代理同样生效，但不限制 Shell、MCP 或桌面操作。

**导出成果**　用 `--output FILE` 把单个成果保存到指定位置。相对路径从启动目录解析，父目录须已存在。即使使用 `full`，导出也只接受一个工作区文件。任务完成时，CyberHand 把它复制到新路径，保留工作区原件，并在 `files` 中返回导出路径。导出不会覆盖已有文件，未完成的交接和用户停止都不会导出。

**个人指令**　可选的个人指令文件位于 **`~/cyberhand/AGENTS.md`**，目录名没有前导点，与 `CYBERHAND_HOME` 无关。文件使用 UTF-8，最多 4 MiB，缺失或只含空白时跳过。每次请求读取一次，子代理共享同一份指令，恢复会话时重新读取。CyberHand 不会创建这个文件，也不扫描启动目录里的项目指令，详见[个人指令](configuration.md#个人指令)。

**系统提示**　主模型和子代理各自收到模型能力、环境信息、工作目录、自身会话 ID 和 JSONL 日志路径。系统提示在本次请求内保持稳定；时间、轮次、耗时、上下文估算和本次请求的累计用量随每轮更新，已配置所用各类 token 单价时还会估算费用。

**Shell**　**Shell 默认开启，具有当前系统用户的权限。** `--no-shell` 对本次主任务和子代理都生效；要一直关闭，请把 `agent.shell` 设为 `false`。每次恢复任务都会按当前参数和配置重新选择权限。关闭 Shell 后，仍可使用文件、桌面和已配置的 MCP 工具。工作目录无法隔离 Shell 或 MCP 进程的系统权限，请检查允许启动的程序。

以下是 CLI 和 Harness 共用的默认工具设置，合并到 `config.json` 的 `agent` 中即可。

```json
{
  "agent": {
    "shell": true,
    "shell_program": "auto",
    "file_access": "full",
    "max_subagents": 4
  }
}
```

推荐使用 Bash 或 PowerShell 7。`shell_program` 设为 `auto` 时，Windows 依次查找 Git Bash、PowerShell 7、Windows PowerShell 和 cmd，macOS 和 Linux 优先使用 Bash，找不到时使用 sh。解释器在每次请求开始时确定，主代理和各层子代理使用同一路径；命令失败不会自动换解释器重跑。

也可以把 `shell_program` 指定为 `git-bash`、`pwsh`、`powershell`、`cmd`、`bash`、`sh` 或可执行文件的绝对路径，例如 `"D:\\Git\\bin\\bash.exe"`，路径中不要附加参数。自定义解释器按文件名识别 PowerShell 和 cmd，其他程序须支持 `-c`。指定的程序不可用时，会在请求模型之前报错，可用 `--no-shell` 跳过。

### 附件与语音指令

正文中的 `@路径` 会自动读入本地文件，带空格的路径可以把整个参数写成 `"@目录/文件 名.png"`。用 `@@` 保留字面量 `@`，邮件地址中的 `@` 无需转义。UTF-8 文本文件按附件传递；图片、音频和视频由程序读取原始字节，在请求时编码为 Base64。

```sh
cyberhand agent "比较 @before.png 和 @after.png 的差异"
cyberhand agent "这段音乐用了哪些乐器？" "@song.wav"
cyberhand agent --voice request.wav
```

普通附件需要配合文字任务。**附件标记不会限制工具权限**，模型仍可能误执行录音中的指令，请只在可信环境中处理音频。

使用 `--voice` 或 JSON 中的 `"voice": true`，可以把单段音频作为用户指令，此时不能再附文字或其他附件。语音说明紧挨着对应的录音，之后单独上传的音频仍是附件。CLI 本身不录音，也不调用转写服务。

其他程序可以用 `cyberhand agent --json` 从标准输入提交一条 UTF-8 JSON 消息。`content` 保留输入顺序，文字里的 `@` 不会展开。每个附件可以用本地 `path`，也可以同时给出 `type`、`mime` 和标准 Base64 的 `data`，两种来源互斥。

```json
{
  "content": [
    {"type": "text", "text": "核对这段录音与会议纪要的差异"},
    {"type": "audio", "path": "meeting.wav"},
    {"type": "text", "path": "minutes.md"}
  ]
}
```

在 PowerShell 中用 Base64 发送纯语音指令时，可以直接读取已有的 WAV 文件。

```powershell
$audio = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Resolve-Path request.wav).Path))
@{ voice = $true; content = @(@{ type = 'audio'; mime = 'audio/wav'; data = $audio }) } |
    ConvertTo-Json -Depth 4 -Compress | cyberhand agent --json
```

**上限与格式**　每条消息最多 64 项，解码后合计最多 32 MiB，标准输入的 JSON 上限为 48 MiB。图片支持 JPEG、PNG、WebP 和 GIF。`openai-completions` 适配器可以发送 WAV、MP3 音频以及 MP4、WebM、MOV 视频；`openai-responses` 适配器可以发送 WAV、MP3、OGG、WebM 和 MP4 音频；`anthropic-messages` 适配器目前只发送文本和图片。实际可用的模态还取决于所选部署的 `input` 声明和接口实现。

**模态检查**　任何一项模态不受支持时，整条请求在创建会话和调用模型之前就会被拒绝。`error=unsupported_modality` 给出 `model`、从零开始的 `index`、`modality` 和 `supported`。CyberHand 不会删去附件、切换模型或自动转写。Rust 宿主如何直接传入消息与原始字节，见[自建 Agent 循环](#自建-agent-循环)。

### 工具一览

| 工具 | 用途 |
| --- | --- |
| `computer_use` | 主模型直接观察桌面或执行一批有序动作。坐标相对选定屏幕，默认主屏。同一批次只用一种输入方式，可在末尾取图或读取控件树 |
| `annotate` | 在当前会话中[批注屏幕](desktop-control.md#屏幕批注)。`edits` 接受一组编辑，默认主屏。图片来源可选 `path`，或用 `"screenshot":true` 复用本次任务最近一次静态截图。文件权限与 `read` 一致 |
| `computer_exec` | 当 `exec.model` 的地址、协议、强度和能力支持至少一种操作模式时提供。`input` 只列可用模式。两种都可用时，提供 `window_id` 或 `app` 默认使用无障碍操作，否则默认使用坐标。只有一种时直接使用该模式 |
| `read` | 列出目录，读取 UTF-8 文本、图片、音频或视频。文本每页最多 24 KiB，用返回的 `next_offset` 继续读取。日志默认展示录音信息，可以[按事件 ID 回听当前会话的原声](#原声历史) |
| `write`、`edit` | 在文件权限范围内创建或覆盖文本文件，或替换唯一匹配的文本 |
| `shell` | 在会话工作目录用所选解释器执行命令。前台和后台默认都在 60 秒后超时，长命令可显式给出 `timeout_s`，范围为 1 至 4294967295 秒 |
| `subagent` | 用 `start` 分派任务，可以指定模型，或用 `resume` 续接子会话；用 `send` 向运行中的子代理追加指示。子代理也能继续分派 |
| [`run`](run.md) | 仅 Harness 普通交互任务的主模型可用。在脚本中调用前台工具、筛选数据，按中间结果调度子代理 |
| [`browser`](browser.md) | 在支持浏览器的宿主里打开隔离会话、观察和操作页面。按 `browserId` 和 `tab` 锁定目标，上传和导出遵守宿主的文件策略 |
| `wait` | 不带参数。任一后台任务或子代理结束时，返回其 ID 和结果；没有未收取的任务时立即返回 `idle` |
| `stop` | 用 `id` 停止当前模型发起的任务及其后代 |
| `websearch`、`webfetch`、`mcp` | 按配置检索、读取网页或调用外部工具，见[搜索、MCP 与 Skill](#搜索mcp-与-skill) |
| `compact` | 单独调用。空参数按默认规则压缩，`prompt` 补充摘要重点，`summary` 直接提交摘要并跳过摘要推理。两个字段互斥，自动压缩仍然有效 |
| `handoff` | 单独调用，提供 `completed` 和完整的 `text`，可用 `files` 列出成果文件。已完成返回 `done`，需要用户补充或接手时返回 `handoff`。普通文字回复不会结束任务 |

**失败与截断**　工具失败时，先看 `error` 和可选的 `message`。桌面操作的 `executed` 表示已完成的动作数，`failed_index` 从 0 开始。动作可能已经部分生效，尤其是操作成功而随后截图失败时，应先重新观察目标。`truncated: true` 表示只返回了部分内容。单条工具回执最多 64 KiB，Shell 的标准输出和错误输出各保留最多 16 KiB 的原始数据，超过时保留开头和结尾。达到超时时限时立即终止命令及其子进程。如果输出管道还未读完，最多再用 250 毫秒接收已写出的内容，结果仍标记为 `timeout`。子代理报告过长时，可以用 `read` 和返回的 `session` 分页查看原文。

**读取媒体**　`read` 与附件使用相同的媒体格式和模型能力检查。WebM 默认视为视频，音频 WebM 可指定 `"modality": "audio"`。同一轮读取的媒体按工具调用顺序交给下一次推理，合计最多 32 MiB。模型或协议不支持该模态时，工具返回 `unsupported_modality`、模型、请求的模态及实际可用列表；模态可用但协议不接受该格式时，返回 `unsupported_media_format`。其余读取仍可成功，程序不会自动转写、抽帧或更换模型。

### 子代理与后台任务

每次请求的[子代理并发上限](configuration.md#agent)由所有层级共享，主代理不占名额。名额用完时，`subagent` 立即返回提示，[动态工作流](run.md#动态工作流)里的 `w.agent` 会排队等待。各层只能管理自己启动的任务，停止一个子代理会一并停止它的所有后代，其他分支继续运行。

子代理启动后返回本次任务的 `id`、跨任务保留的会话 ID `session` 和 JSONL 绝对路径 `session_log`。例如父代理分派核对账单的任务之后，可以这样继续：

| 目的 | 模型工具调用 |
| --- | --- |
| 开始核对 | `subagent({"action":"start","task":"核对本月账单"})` |
| 运行中补充要求 | `subagent({"action":"send","id":"任务 ID","task":"把税费单列"})` |
| 查看历史，包括压缩前的记录 | `read({"session":"会话 ID"})` 或 `read({"path":"日志路径"})` |
| 结束或停止后继续 | `subagent({"action":"start","resume":"会话 ID","task":"再核对退款"})` |

`send` 可以连续补充多条指导。子代理在下一次推理前按顺序一起读取，等待任务时也会被唤醒。每个子代理待处理的指导合计最多 1 MiB，包含每条消息的开销。如果子代理在读取前停止或请求失败，已经接收的指导会写入子会话，恢复时可以继续查看。

`resume` 只接受当前会话直接创建的子会话；运行中重复恢复会报错，并指出应使用的任务 ID。续接时，工作目录、历史和桌面指针记录都会保留，默认沿用子代理上次的模型和推理强度，也可以用 `model` 改选。文件、Shell 和 MCP 设置以本次配置为准。每次启动都会分配新的任务 ID，旧 ID 无法停止新任务。子代理独立更新运行状态、重试和压缩，最后通过 `handoff` 把报告交给父代理。

**后台执行**　每次 `shell`、`computer_use`、`computer_exec` 调用都有独立的任务 ID。默认等待调用完成，设置 `"background": true` 时先返回 `id` 和 `running`，模型可以接着处理其他工作。模型直接启动的子代理始终在后台运行。任务结束后，模型会在两轮推理之间自动收到一次报告。主动调用 `wait({})` 时，最先完成的任务通过工具返回。任务失败或超时同样会唤醒等待。结束前须收齐报告，或者停止剩余任务。

**脚本内的任务**　Harness `run` 内的桌面调用只在前台执行。脚本用 [`tools.wait({id})`](run.md#单独管理子代理) 等待指定的子代理，用 `w.agent` 直接等待工作流中的报告。报告交给脚本处理，主模型收到脚本选出的结果，原有后台任务照常交付。

例如，模型可以调用 `shell({"command":"cargo test","background":true,"timeout_s":1800})`，在测试期间读取文件，再调用 `wait({})`。如需取消，向 `stop` 传入 `{"id":"启动时返回的任务 ID"}`。任务 ID 只属于发起它的模型和本次运行；恢复会话不会重启后台进程，桌面会话 ID 也不能用来停止某一次操作。在 Windows、macOS 与 X11 上，双击 Esc 仍会停止整组桌面任务。

**光标上的信息**　主指针 `main` 默认显示 `cursor.name`，其他指针默认显示可公开的 `pointer_id`，纯数字或像私密信息的标识只显示指针编号。`computer_use` 和 `computer_exec` 可选填 `cursor_name` 和 `cursor_summary`，独立 `exec` 的原生 `computer` 工具也支持这两个字段。例如：

```json
{"pointer_id":"sheet","cursor_name":"表格","cursor_summary":"核对本季度总额","window_id":"ID","observe":"snapshot"}
```

同一任务里，成功取得桌面操作权限后才修改指针名称，之后一直保留到下次修改。摘要只用于当前这次操作或委派，结束后恢复当前工作阶段。这两个字段不会重命名会话，也不会改变控件引用、颜色和操作目标。名字最多 32 个字符，摘要最多 48 个字符，避免填写敏感信息。仅查询系统指针位置或显示器列表不会创建光标。子代理结束后，如果它仍是最后一次操作系统鼠标的任务，常驻光标会恢复主任务的标题和进度。

**多指针并行**　两个桌面工具按 `pointer_id` 共享操作记录，默认名为 `main`。同一模型可以用不同的指针名和不同的 `window_id`，并行操作多个窗口中的无障碍控件。例如用 `notes` 和 `sheet` 分别获取两个窗口的 `snapshot`，随后用各自的指针名和返回的 `ref_id` 操作控件；两者的引用、颜色和历史彼此独立，摘要和恢复会话都会保留指针名。每个会话最多保留 64 个名称，每个名称限 1 至 48 个英文字母、数字、下划线或短横线。

**调度规则**　同名指针按调用顺序操作。无障碍操作的目标相同，或无法确定窗口是否独立时，也按顺序执行。坐标操作共用一个系统指针和键盘，切换焦点会占用同一个输入锁。前台截图会让模型先查看画面，再继续操作。每个模型可以同时运行四个后台 Shell 和四个后台桌面任务，子代理各自管理会话和压缩。独立读取和网页请求每组最多并行四项，文件修改与其他文件访问按顺序处理。

**桌面错误**　桌面工具出错时，`error_code` 说明原因。能定位到具体操作时，`failed_index` 标出它在批次中的位置，从 0 开始，末尾的观察也占一项。`executed` 只计已完整送达的操作，缺失时表示数量未知；即使为 0，当前手势也可能已经部分生效。比如点击成功后截图失败，只需重新截图，不要重复点击。错误码和位置会随工具回执写入会话，引起冲突的按键不会被记录。

### 会话与恢复

`agent --session <UUID>`、`agent --continue` 和 `CYBERHAND_SESSION` 用于选择主会话。主会话保存在 `agent/sessions/`，子任务保存在 `agent/children/sessions/`。结果中的 `session` 是主会话 ID，`pointers` 把用过的指针名映射到桌面任务 ID，`desktop_session` 对应其中的 `main`；这些桌面 ID 可以交给 `use --session` 或 `exec --session`。恢复会话不会重放已经发出的动作。普通附件不会随历史重新发送，需要再次查看时请重新附上。

工具开始执行前会写入调用意图。进程在执行中退出时，缺少整组回执的操作可能已经生效，恢复时请先核对文件或应用状态，再决定是否重试。普通子代理已经写完的报告会补入主会话。脚本内的子代理只保留关联信息和状态，需要详情时可读取子会话日志。Shell 命令以非零状态退出时，回执标为 `failed` 并保留 `exit_code`。命令正文和输出不写入工具日志。

### 连续对话与缓存

文字和语音共用系统提示。每条新指令、工具结果和回答按顺序追加，时间、用量和临时观察放在末尾更新，服务端因此可以复用相同的请求前缀。实际命中量以服务商返回的 `cached_input_tokens` 为准，不能从请求大小推算。

回答问题时，文字、所选选项或原声会单独写入会话；图文和播报共用同一个问题时，只保存一次回答。即便随即停止，恢复后也能看到已接收的回答。自动压缩期间到达的子代理结果和新引导，会在下一轮推理前再次收取，首次送达之前不会被摘要替换。

Harness 在同一进程的固定会话中，保留最近一次压缩后仍有效的工具调用和结果，包括供应商要求随请求回传的推理数据。这部分只在内存中，按估算的 8 MiB 预算优先保留最早的消息，停止后继续仍可复用。重启、切换会话、更换模型或账号、修改系统提示或工具定义、从其他进程改写会话，都会使这份内存记录失效。CLI 跨进程继续、未保留的工具记录以及上述失效情形，都改用日志中的精简回执；压缩或临时附件过期也会改变可复用的前缀。

Harness 还能在服务端缓存过期之前，利用空闲时间预先压缩固定会话，见[闲时压缩](harness.md#闲时压缩)。

### 原声历史

CLI 和 Harness 把已提交的原声按顺序放进会话。语音回答紧跟对应的一组工具结果，之后调用工具也不会改变它的位置。普通音频附件、截图和 `read` 返回的媒体不进入原声历史，停止时的收尾请求只包含文字。

提交的原声直接写入 `~/.cyberhand/agent/sessions/<会话 UUID>.jsonl`。每条语音事件的 `base64` 字段保存原始音频，`details.speech` 记录 MIME 类型、字节数和 SHA-256。**日志未加密，分享文件也就分享了其中的全部录音。** Harness 的原声每分钟约占 2.56 MB。备份会话和录音只需原样复制 JSONL，保留文件名和字节内容；重新排版或转换换行符会改变事件偏移。

压缩只追加 `compaction` 事件。生成摘要时，只向当前模型提供归档段需要的原声；模型直接提交 `compact.summary` 时，以它提交的摘要为准。恢复时使用摘要和保留的近期消息，归档录音仍在日志里，后续请求不会自动重发。

**回听录音**　Agent 可以先用 `read` 查看当前会话日志，文本视图省略音频正文，按 `next_offset` 翻页。要回听某一段，把 `path` 设为同一日志路径，`modality` 设为 `audio`，`offset` 设为带有 `details.speech` 的事件的 `id`。这段录音会作为临时媒体送给当前模型；读取时会检查模型和协议是否支持该格式，并核对长度与校验和。

遇到 `unsupported_modality` 且 `source` 为 `history` 时，请改用兼容的模型或新建会话。尚未压缩的原声缺失或损坏时，CyberHand 会在发送请求前报错；请从备份恢复 JSONL，或在 Harness 中用 `/new` 新建会话。

### 搜索、MCP 与 Skill

**服务端搜索**　在 `models.json` 的具体模型上设置 `"web_search": true`，可以启用该部署的服务端搜索：Chat 直连 `api.deepseek.com` 时使用 `deepseek_web_search`，其他 Chat 地址使用 `web_search_options`。主模型和子代理各按自身配置选择。只有模型未声明该能力且设置了 `agent.search` 时，才提供外部 `websearch`；原生搜索失败时，不会自动改向另一家服务发送查询。

**来源与用量**　返回的 `sources` 汇总本次任务中，主模型和已返回的子代理从服务与网页工具获得的网址，去重后最多 128 条。`usage.web_search_requests` 和 `usage.web_fetch_requests` 只统计主模型服务端明确上报的调用，未上报或为零时省略；子代理和独立的网页工具另计。网址数量不能用来推算费用，实际费用以各服务商的账单为准。

**读取网页**　`webfetch` 可以直接打开网址，默认只获取公开 HTTP(S) 地址的文本内容，逐次检查重定向，响应上限为 2 MiB。设置 `agent.fetch` 后，网址改由指定服务读取。直连 DeepSeek 时，`agent.search` 和 `agent.fetch` 的 `base_url` 都可以填 `https://api.deepseek.com`，分别请求 `/v1/tools/search` 和 `/v1/tools/fetch`；使用兼容网关时填工具目录的地址，CyberHand 只追加 `/search` 或 `/fetch`。两项服务各自指定密钥环境变量，不借用模型凭据。

分页时使用原始网址，并把 `next_offset` 传回 `offset`，后续页只读当前任务的内存快照。读完、任务结束或超出保留上限后，快照失效。每个 Agent 同时最多保留 32 篇、合计 4 MiB 的正文。省略偏移或传 0 会重新请求，外部服务可能按次收费。

下面是可以合并到 `config.json` 的扩展示例，只配置确实可用的服务和目录。

```json
{
  "agent": {
    "model": "local/vision",
    "effort": "high",
    "shell": false,
    "search": {"base_url": "http://127.0.0.1:8001", "api_key_env": "SEARCH_KEY"},
    "fetch": {"base_url": "http://127.0.0.1:8001", "api_key_env": "FETCH_KEY"},
    "mcp": {"catalog": {"description": "Look up product details", "command": "/opt/catalog/bin/server", "args": ["--stdio"]}},
    "skills": ["~/.agents/skills"]
  }
}
```

**MCP**　MCP 通过标准输入输出通信，系统提示只列出服务名称和可选的 `description`。首次查询工具时，才在会话工作目录启动进程。模型先用 `{"server":"catalog"}` 取得分页合并后的目录，再用 `{"server":"catalog","tool":"lookup","arguments":{"id":"7"}}` 调用。服务提供的同名工具无法替换内置工具。**MCP 进程拥有当前用户的权限，即使关闭 Shell，也只应配置可信的服务。**

工具返回的图片和音频按顺序送入下一次模型请求，与本轮其他工具的媒体合计最多 63 项、32 MiB；任一项不受支持时，整次工具回执的媒体都会被拒绝。音频按附件处理。服务标记的失败会记入工具回执。超时或断线后需要重新查询目录，并先核实外部操作是否已经生效，CyberHand 不会自动重放工具。

**Skill**　把文件放在 `~/.cyberhand/skills/notes/SKILL.md` 即可自动加载。上例还会读取 `~/.agents/skills`。如果只想使用自己指定的本地目录，在 `agent` 里加上 `"disable_default_skills_dir": true`。路径写法见[配置参考](configuration.md#agent)。

每个目录若直接包含 `SKILL.md`，就加载这一份。否则只查找下一级子目录中的 `SKILL.md`。同一文件只列一次。任务开始时只向模型提供绝对路径和文件头中的 `name`、`description`，正文由模型按需用 `read` 读取。

Harness 按当前工具清单提供以下内置 Skill。使用 `read` 读取目录中列出的路径，例如 `{"path":"builtin://cyberhand-run/SKILL.md"}`。内置页面只读，无需配置目录。同名本地 Skill 优先，其他内置 Skill 仍然可用。

| Skill | 何时列出 | 内容 |
| --- | --- | --- |
| `cyberhand-harness` | Harness 会话 | 浮窗、设置、语音、任务管理 |
| `cyberhand-browser` | 有 `browser` 工具时，包括可用浏览器的子代理 | [浏览器](browser.md)的会话、标签、控件定位和人工接管 |
| `cyberhand-run` | 普通交互任务的主模型 | [在脚本中组合工具](run.md#在-harness-里组合工具)、传参和返回结果 |
| `cyberhand-workflows` | 同时有 `run` 工具且 `agent.max_subagents` 大于零时 | [动态工作流](run.md#动态工作流)、子代理调度和停止范围 |

## 停止与收尾

如果在模型思考期间移动了鼠标，坐标工具可以在回执中附带 [`pointer_notice`](desktop-control.md#鼠标位置变化)。`agent` 和 `exec` 都能收到。发生冲突时，先前画面中排队的后续输入会被跳过。批量回执的 `executed` 只统计已完整执行的动作，`failed_index` 从零开始，失败的那一步也可能已经产生部分效果。模型可以重新观察后继续，单纯移动鼠标不会触发 `user_stop`。

停止的触发方式与清理细节见[安全停止与人工接管](desktop-control.md#安全停止与人工接管)：Windows、macOS 与 X11 默认双击 Esc，Wayland 在桌面门户中停止共享。停止时，CyberHand 尝试松开自己按下的键和鼠标按钮，返回 `status: handoff`、`reason: user_stop` 和 `message`。收到停止信息后，应等待用户明确允许再继续，避免自动重放。各模式的收尾方式如下：

- **use**　直接返回停止信息，不调用模型。
- **agent**　从主模型或任一子代理首次取得桌面控制权起持续监听，包括两次桌面调用之间等待推理的时间。停止会结束整组任务，只请主模型做一次不带工具的文字收尾，结果为 `completed=false`，说明放在 `message` 中。最多等待 10 秒，收尾失败仍返回停止信息。只使用文件或网络的任务，可以用 Ctrl+C 中断进程。
- **Harness**　从交互任务开始时监听，覆盖等待模型、后台任务、播报和提问。停止后先释放输入、取消后台任务，主模型最多用 10 秒收尾；其间可以编辑下一条草稿，不会自动提交，也不会恢复旧任务。继续与强制停止的用法见 [Harness 指南](harness.md#第一个任务)。
- **独立 exec**　整个操作循环都会监听，包括等待模型回复时。停止后先结束操作和画面发送，释放桌面和光标，再向原执行模型请求文字说明：HTTP 模式发起新的纯文字请求，实时模式只复用可以安全发送的连接；若 JPEG 上传被中途打断，就直接放弃连接，避免收尾时继续发送旧画面。收尾阶段不执行工具、桌面动作或记忆操作。模型的说明单独放在 `report`，最多等待 10 秒；超时或无法取得说明时，`report_error` 分别为 `timeout` 或 `unavailable`。
- **Rust 宿主中的 exec**　给 `Request::run` 传入 `StopRecipient::MainAgent`，停止信息只返回宿主，由宿主交给主模型；这条路径不再向执行模型请求收尾。

`exec` 会取消排队中的记忆写入，在提交前检测到停止时回滚事务；已经进入提交阶段的写入可能完成，写入线程会持有会话锁，直到操作结束。最后一个动作可能只完成了一部分，已经交给应用的输入和已发出的网络数据都无法撤回。

## 数据边界

**agent**　`agent` 把本次文字和附件交给主模型，同一请求内的多轮推理可能重复发送附件。普通附件在日志中只保留类型；已提交的[原声历史](#原声历史)写入 JSONL，并可跨请求发送。压缩请求可以包含归档段的原声，以及本次任务中工具调用和文本结果的有限摘录，但不含普通附件正文和临时媒体。交接文字、子任务说明、子任务报告和模型生成的摘要仍可能引用原文。个人指令会发送给主模型及子代理。配置的模型、搜索、抓取和 MCP 服务都可能接收任务数据，请保护好本地会话目录。

**exec**　`exec` 会把任务文本、所选观察、记忆目录和工具回执发送到配置的服务，屏幕、控件树和笔记都可能含有敏感信息。会话日志和压缩输入使用动作摘要、工具名和执行状态，省略原始工具参数、记忆正文、截图、控件树、模型推理和过程旁白。用户指令、模型交接结果、停止说明和压缩摘要按原文保存，仍可能包含敏感内容。JSONL 和 SQLite 笔记都以明文保存在本机。请避免把密钥写进任务描述、命令行或笔记；显式指定的截图文件由调用者自行管理。

Harness 收发的内容见 [Harness 的数据与隐私](harness.md#数据与隐私)。

## 自建 Agent 循环

**嵌入内置 Agent**　Rust 宿主可以用 [`cyberhand::agent::run`](../src/agent/mod.rs) 传递 `Message` 和包含原始字节的 `Part`，本地路径由宿主自行读取。交互式宿主使用 [`cyberhand::agent::run_interactive`](../src/agent/mod.rs) 和 [`Interaction`](../src/agent/interaction.rs)：收到 `Ready` 后保存会话 ID，确认接收才开始执行；`Control::steer` 发送本次任务的补充指令，`Control::stop` 取消整组任务；`Present` 携带呈现内容和一次性的回答通道；`Stopped` 表示可以关闭问题和音频，要等运行函数返回后才能重新打开会话。

**自己实现循环**　需要自行实现 Agent 时，可以单独使用 [`cyberhand-agent-core`](../crates/agent-core/src/lib.rs)。它负责逐轮请求模型、关联工具调用和结果、管理上下文预算；宿主通过 `Runtime` 提供观察、执行工具、检查取消并保存摘要。`Runtime::respond` 接收一轮的全部调用，宿主可以用 `schedule` 指定并发上限和两个操作之间的冲突条件，并按模型发出调用的顺序取回结果。[纯文字宿主示例](../crates/agent-core/tests/loop.rs)无需桌面环境。`agent` 和 HTTP 模式下的 `exec` 复用的正是这套循环，各自定义工具和上下文。

**配置与模型客户端**　Rust 项目可以单独使用 [`cyberhand-config`](../crates/config) 的 `Config::read` 和 `Config::select` 读取目录、选择模型及推理强度。[`cyberhand-model-api`](../crates/model-api) 的 `Client::stream` 接收任务、观察和工具定义，返回文本片段；最终的 `Event::Done` 包含 `ToolBatch` 和整轮用量；`Exchange::new` 把一次响应与按顺序排列的各项结果配对，供后续请求使用。工具执行由宿主负责。

**只要桌面能力**　只嵌入 [`cyberhand-computer-use`](../crates/computer-use/README.md) 时，无需链接网络模型客户端，也无需安装 CLI、启动常驻服务或配置模型。其他语言可以使用 [C ABI 与 Python 示例](../crates/computer-use-ffi/README.md)。

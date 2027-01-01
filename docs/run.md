# 脚本与动态工作流

> 君子生非异也，善假于物也。
> ——《荀子》

`run` 让一段 JavaScript 在本机完成多次工具调用。脚本可以读结果、写条件、做汇总，外部操作由 Rust 执行。解释器随程序一起安装，无需 Node.js。运行前请读懂脚本，它可以操作真实应用。

| 入口 | 谁提供脚本 | 可以做什么 |
| --- | --- | --- |
| `ch run` | 你或调用 CLI 的程序 | 直接操作桌面和浏览器、绘制批注，也可以把某个步骤交给配置好的执行模型 |
| Harness 的 `run` 工具 | 普通交互任务的主模型 | 调用已开放的前台工具，整理结果，调度子代理和动态工作流 |

`ch agent`、子代理和全双工通话的模型工具列表里没有 `run`。Harness 中可以用自然语言提出需求，例如“逐份核对这些订单，只把有疑问的交给另一个子代理复查，最后给我一张差异表”。模型决定是否调用 `run`。浮窗没有 `/run` 指令。模型可通过[内置 Skill](agent-and-exec.md#搜索mcp-与-skill) 按需读取 `cyberhand-run` 的脚本示例和 `cyberhand-workflows` 的编排方法。

- [从命令行运行](#从命令行运行)
- [浏览器脚本](#浏览器脚本)
- [观察与操作桌面](#观察与操作桌面)
  - [在画图里画一幅风景](#在画图里画一幅风景)
- [在 Harness 里组合工具](#在-harness-里组合工具)
- [单独管理子代理](#单独管理子代理)
- [动态工作流](#动态工作流)
- [停止与资源限制](#停止与资源限制)

## 从命令行运行

可以直接写脚本，也可以用 `--file` 读取 UTF-8 文件。`--file -` 从标准输入读到文件末尾。用 `--args` 传 JSON 数据，避免把文件名、引号或外部文本拼进源码。

```sh
ch run --args '[3,5,8]' 'return args.reduce((a,b) => a+b, 0)'
ch run "return (await tools.computer_use({observe:'pointer'})).data.at"
ch run --file inspect.js --args '{"window":"窗口 ID"}'
```

第一条命令只做计算，不打开桌面、不创建会话。标准输出只有一行 JSON，`console.log` 不会混进结果。脚本可以直接用 `await`，用 `return` 选出需要保留的值。省略返回值时，`result` 为 `null`。

```json
{"status":"ok","calls":0,"executed":0,"result":16}
```

`args` 在 CLI 中默认是 `null`，可传任意 JSON 值。`Object.keys(tools)` 可查看本次可用的方法。每个方法接收一个参数对象，请等待它的 Promise。CLI 的 `tools.computer_use`、`tools.annotate` 和 `tools.browser` 无需模型，配置执行模型后还可用 [`tools.computer_exec`](#把一个步骤交给执行模型)。解释器只能加载支持的内置模块和明确授权的项目模块，不能直接调用 Shell。网页可以运行脚本并发起网络请求。

### 复用 Playwright 脚本

CLI 和 Harness 的 `run` 可以直接从 `playwright`、`playwright-core` 导入内置浏览器接口，从 `@playwright/test` 或 `playwright/test` 导入 `expect`。支持静态导入、`await import("playwright")` 和 `require("playwright")`。模块名需写成字符串字面量。使用 `test()`、夹具或测试配置时请用 `ch test`。

可以直接运行录制器生成的独立 JavaScript。若入口的最后一条语句是 `(async () => { … })()` 或 `(async function () { … })()`，`run` 会等它完成并报告异常。需要返回数据时请写 `return`。其他并发任务仍需在脚本里显式等待。

内置的 `buffer` 提供 `Buffer`，`url` 提供 `URL`、`URLSearchParams`、`fileURLToPath` 和 `pathToFileURL`。`path` 支持当前系统的路径拼接、解析、格式化和相对路径计算。三者都接受 `node:` 前缀。可用 `path.join(__dirname, "fixture.txt")` 或 `fileURLToPath(new URL("./fixture.txt", import.meta.url))` 指定脚本旁的文件。`path.resolve` 以项目根目录或单文件的所在目录为基准。未指定目录的内联脚本只处理相对路径和显式传入的绝对路径。路径计算不授予读写权限。

```js
import { chromium } from "playwright"
import { expect } from "@playwright/test"

const browser = await chromium.launch()
try {
    const page = await browser.newPage()
    await page.goto(args.url)
    await expect(page).toHaveTitle(/Example/)
    return await page.title()
} finally {
    await browser.close()
}
```

CLI 的 `--file` 支持 `.ts`、`.mts`、`.cts`、`.tsx` 和 `.jsx`。Rust 在执行前转换 TypeScript 和 JSX，支持枚举、命名空间与构造器参数属性，运行时不做类型检查。引用本地 JS、TS、JSX、TSX、JSON 文件时，用 `ch run --module-root ./scripts --file ./scripts/main.ts` 授权源码目录。入口和依赖都要在该目录内，内联脚本和标准输入从目录根部解析。导入时遵循与测试相同的路径映射和文件检查，合计最多 128 个模块，链接后的程序上限 128 KiB。先审查所有依赖，模块会继承脚本本身的工具权限。`--module-root` 和浏览器上传下载用的 `--browser-root` 分别授权。Harness 的 `run` 只允许内置模块。

## 浏览器脚本

`browser` 和 `page` 封装了 [Rust 浏览器操作](browser.md)。只操作无头浏览器时无需打开桌面。使用 `--browser-controller`、`--browser-session` 和 `--browser-id` 复用已有实例。用 `--browser-root 目录` 可授权当前脚本在该目录内进行[浏览器文件操作](browser.md#脚本事件和文件)。以下脚本创建临时浏览器并在退出前关闭。

```js
await browser.open({url: "data:text/html,<input aria-label='Query'>"})
try {
    const query = page.getByLabel("Query")
    await query.fill("CyberHand")
    await expect(query).toHaveValue("CyberHand")
    return await query.inputValue()
} finally {
    await browser.close()
}
```

## 观察与操作桌面

先用 `ch use --input accessibility list-windows` 查看窗口，取目标窗口的 `id` 传给脚本。下面的 `inspect.js` 查找文本框，只返回名称和引用。除了指定 `window_id`，也可用 `app` 按应用名或唯一的标题片段定位。两者只选一个。

```js
const result = await tools.computer_use({
    window_id: args.window,
    observe: "snapshot"
})
return result.data[0].nodes
    .filter(n => n.role === "textfield" && n.ref_id)
    .map(n => ({name: n.name, ref: n.ref_id}))
```

### 批次与返回值

`computer_use` 每次可带最多 32 个有序的 `actions` 和一次尾随的 `observe`，至少提供一项。整批校验通过后才开始执行。**同一批只用一种输入方式**，需要切换时另起一次调用。CLI 按发起顺序处理调用。

| 用途 | 传给 `tools.computer_use` 的对象示例 | 如何取结果 |
| --- | --- | --- |
| 列屏、查询指针 | `{observe:"list-displays"}` 或 `{observe:"pointer"}` | 分别读 `data.displays` 和 `data.at`，各自单独调用，不创建会话 |
| 列出窗口 | `{observe:"list-windows"}` | `data[0].windows` |
| 查看控件树 | `{window_id,observe:"snapshot"}` | `data[0].nodes` |
| 查找控件 | `{window_id,actions:[{type:"find",role:"textfield"}]}` | `data[0].nodes` 中的 `ref_id` |
| 读取控件 | `{window_id,actions:[{type:"read",ref}]}` | `data[0].node` |
| 点击控件 | `{window_id,actions:[{type:"click",ref}]}` | 检查回执，重新观察目标 |
| 点击屏幕 | `{display,actions:[{type:"click",at:[120,80]}]}` | 坐标相对指定屏幕左上角，省略 `display` 时用主屏 |
| 长按鼠标 | `{actions:[{type:"stroke",points:[[120,80],[120,80]],duration_ms:600}]}` | 两个相同的点让鼠标在原地按住 600 毫秒，对应 `ch use click 120 80 --duration-ms 600` |
| 长按键盘按键 | `{actions:[{type:"hold",key:"shift",duration_ms:600}]}` | 按住 600 毫秒后松开。需要配合点击等动作时用 `modified` |
| 局部截图 | `{observe:"screenshot",region:{at:[120,80],size:[640,360]}}` | CLI 返回独立 JPEG 的 `path`、`origin`、`width` 和 `height` |

批次的 `data` 数组只收录产生数据的操作，顺序与执行顺序一致。不能用 `actions` 的下标推算相应数据的位置。控件定位、键鼠动作与截图范围分别见[无障碍输入](desktop-control.md#无障碍输入)、[坐标输入](desktop-control.md#坐标输入)与[多显示器与坐标](desktop-control.md#多显示器与坐标)。

### 核对目标再写入

下面的脚本用于只有一个文本框的测试窗口。它核对完整标题和匹配数量，读回写入的文字。若目标不唯一或引用失效，应重新观察，避免猜测目标。

```js
const list = await tools.computer_use({app: args.title, observe: "list-windows"})
const windows = list.data[0].windows.filter(w => w.title === args.title)
if (windows.length !== 1) throw new Error("需要唯一的目标窗口")
const window_id = windows[0].id
const act = actions => tools.computer_use({window_id, actions})
const found = await act([{type: "find", role: "textfield"}])
const fields = found.data[0].nodes
if (fields.length !== 1) throw new Error("需要唯一的文本框")
const ref = fields[0].ref_id
await act([{type: "set-value", ref, text: args.text}])
const read = await act([{type: "read", ref}])
return {ref, verified: read.data[0].node.value === args.text}
```

`ch run` 直接在当前进程操作桌面。第一次需要会话时，它会新建或选定一个桌面任务，后续调用沿用这个 UUID。可以用 `--session UUID`、`--continue` 或 `CYBERHAND_SESSION` [续接任务](desktop-control.md#结果与任务)，也可以把返回的 `session` 交给 `ch use` 或 `ch exec`。继续使用引用时保持相同的窗口选择器。`--no-cursor`、`--smooth` 和 `--smooth=false` 遵守[光标设置](configuration.md#cursor)。

`tools.annotate({edits:[...]})` 使用[屏幕批注](desktop-control.md#屏幕批注)的编辑格式。CLI 中的笔迹只保留到脚本退出。要贴出本次脚本最近截取的图，使用 `{type:"image",screenshot:true,points:[[100,100]]}`。CLI 脚本不接受图片文件路径。

### 在画图里画一幅风景

在 Windows 11 上，从仓库根目录运行 [paint.js](../examples/run/paint.js)。脚本只用 `tools.computer_use`，无需配置模型。它会占用系统指针，在画图中实际绘制并留下未保存的作品。运行期间可用[停止快捷键](desktop-control.md#安全停止与人工接管)中断，默认为双击 Esc。

```powershell
ch run --file examples/run/paint.js
```

脚本优先复用前台空画布，也会检查后台的画图窗口。画完后标题仍可能是“无标题”，所以只有未命名、能找到画布且撤销和重做均不可用的文档才算空白。找不到时，脚本通过 Win+R 打开新的画图窗口并核对窗口 ID。已有文档和可重做的笔迹都会保留。

脚本使用简体中文和英文控件名定位，先让画布适应窗口，必要时最大化窗口。每笔前重读画布位置，将图案坐标换算到所在显示器。若画图失焦、画布尺寸在绘制中变化，或检测到其他窗口遮挡画布，脚本会停下。

结果里的 `reused` 表示是否复用旧窗口，`strokes` 和 `fills` 是笔画与填色次数，`path` 指向画布截图。下图是一次实际运行的结果。

![Windows 画图中用铅笔和填充工具绘制的雪山、湖面与帆船](run-paint.jpg)

### 把一个步骤交给执行模型

在 [`config.json` 的 `exec`](configuration.md#exec) 中选择模型。运行 `ch run 'return Object.keys(tools)'` 可离线查看是否出现 `computer_exec`。CLI 会检查模型、推理强度和可用的输入方式，实际委托时才读取凭据。**委托会把任务、相关会话历史和桌面观察发给执行模型，可能产生费用。** 请先检查脚本和它导入的模块。

例如，传入已选定的窗口 ID，让模型读出订单的预计送达日期。模型完成后，脚本再读取同一窗口的控件树。若模型需要用户判断，脚本直接返回它的说明。

```js
if (!tools.computer_exec) throw new Error("请检查 exec.model、exec.effort 和 exec.speed")
const window_id = args.window
const report = await tools.computer_exec({
    task: "只读取当前订单的预计送达日期。无法确定时说明原因。",
    window_id
})
if (report.status !== "done") return report
const view = await tools.computer_use({window_id, observe: "snapshot"})
return {date: report.message, controls: view.data[0].nodes.length}
```

- `task` 为必填的非空文本。`input: "accessibility"` 可用 `app` 或 `window_id` 选择窗口，二选一。`input: "coordinate"` 可用 `display` 选择屏幕。省略 `input` 时，提供窗口选择器就走无障碍，否则优先使用坐标。模型只支持无障碍时自动选用无障碍。指定的目标或模式不受支持时会报错。
- 脚本沿用 `exec.model`、`exec.effort`、`exec.speed` 和坐标模式的 `exec.vision`。CLI 的两种桌面调用共用一个前台指针和桌面会话，省略 `pointer_id`、`background`，不能在调用参数里覆盖模型设置。
- `report.status` 为 `done` 表示模型报告完成，`handoff` 表示交回判断。可读 `message`、`session`、`actions` 和 `frames`。外层的 `status: "ok"` 只表示脚本正常返回。桌面或模型请求失败会结束脚本。用户触发[停止快捷键](desktop-control.md#安全停止与人工接管)时，CLI 直接返回 `reason: "user_stop"`，跳过后续脚本和模型收尾请求。

## 在 Harness 里组合工具

模型将脚本放在 `code` 中，另用可选的 `args` 对象传数据，默认为 `{}`。例如，统计一份小文件首个文本页里的非空行数。

```json
{
  "code": "const page = await tools.read({path:args.path})\nreturn {lines:page.text.split('\\n').filter(s => s.trim()).length, more:page.next_offset != null}",
  "args": {"path":"orders.txt"}
}
```

这类用法叫作程序化工具调用（PTC）。脚本拿到各次调用的结果，主模型一次收到 `run` 回执和脚本选出的 JSON。要统计整份大文件，用 `next_offset` 继续读，注意处理跨页的行。

- **前台工具**　`computer_use`、`annotate`、`browser`、`read`、`write`、`edit`、`webfetch`、`show`。`computer_exec`、`websearch`、`speak` 按本次配置开放。参数和权限沿用[内置 Agent 的工具](agent-and-exec.md#内置-agent)。桌面操作可以指定 `pointer_id`，省略 `background` 和 `live`。
- **交付**　图片、音频和视频仍直接交给模型。`computer_use` 截图后，让模型先查看画面再继续操作。用户答复仍按会话规则记录，网页来源仍计入 `sources`。隐藏中间结果只能缩短主模型收到的工具输出，不能阻止已授权的工具或子代理向相应服务发送数据。
- **失败**　前台工具失败会拒绝 Promise。可用 `try/catch` 检查 `error`、`error_code`、`failed_index` 和 `executed`。工具本身不可用或参数无法转换时，也可能得到字符串或 JavaScript 异常。物理输入失败后，同一轮的后续物理输入会跳过。
- **权限**　脚本不能直接调用 `shell`、`mcp`、`compact`、`handoff` 或嵌套 `run`。子代理仍按自己的工具清单和本次配置工作。请按需设置[文件权限、Shell 与子代理上限](configuration.md#agent)。

## 单独管理子代理

需要向运行中的子代理追加指示，或精确选择等待哪个任务时，用 `tools.subagent`。启动返回任务 `id` 和持久的子会话 `session`。脚本内的 `tools.wait({id})` 和 `tools.stop({id})` 只接受本次 `run` 直接用 `tools.subagent` 启动的任务。

```js
const child = await tools.subagent({action: "start", task: args.task})
const report = await tools.wait({id: child.id})
return {status: report.status, message: report.message, session: report.session}
```

运行中可用 `await tools.subagent({action:"send",id:child.id,task:"请把税费单列"})`。结束后用 `action:"start"` 加 `resume:report.session` 续接，会得到新任务 ID。可用 `model` 选择模型。启动时名额已满会立即报错。每个任务都应在脚本结束前等待或停止。

## 动态工作流

`workflow(async w => { ... })` 立即返回句柄，回调可以捕获外层变量。在回调里决定下一步交给谁、哪些结果值得复查、最后如何汇总。比如按文件分派初核，只复查标为 `REVIEW` 的项。

```js
const files = args.files
const review = workflow(async w => {
    const reports = await w.pipeline(files,
        file => w.agent({task: "核对这份订单的合计数，存疑只回复 REVIEW，否则回复 OK。文件名为 " + file}),
        async (first, i) => {
            if (first.status !== "done" || first.message.trim() !== "REVIEW") return first
            return await w.agent({task: "独立复核并简述差异。文件名为 " + files[i]})
        })
    return reports.map((r, i) => ({
        file: files[i], status: r.status, message: r.message, session: r.session
    })).filter(r => r.status !== "done" || r.message.trim() !== "OK")
})
return await review.wait()
```

| 接口 | 行为 |
| --- | --- |
| `w.agent({task, resume?, model?})` | 等到有名额才启动，直接等待报告。先检查 `status`，完成为 `done`，还可能交还判断、失败或取消。启动参数错误会拒绝 Promise |
| `w.pipeline(items, ...stages)` | 每项依次通过各阶段，每个阶段接收上一阶段的值和原下标。快项可先进入下一阶段，最终结果按输入顺序排列 |
| `w.parallel([fn, ...])` | 接受一组无参函数，按可用并发度调度，按传入顺序返回结果 |
| `w.tools.NAME({...})` | 使用属于本组的前台工具。想让操作跟随本组停止，应使用此入口 |
| `w.browser`、`w.page` | 本组独立的浏览器和页面句柄，工作流结束时释放 |
| `await review.wait()` | 取回回调的返回值，回调异常会在此抛出。重复等待得到同一次结果 |
| `await review.stop()` | 停止尚在运行的本组操作及其子代理树，等待清理，返回 `{status:"cancelled"}`。已结束的工作流保留原结果 |

每个句柄只在本次 `run` 中有效，返回前必须等待或停止。回调共用当前 JavaScript 环境，能访问外层变量。**停止的范围由调用入口决定。** 外层 `tools`、其他 `workflow` 和已有后台任务各自独立。工作流没有单独的 JavaScript 线程，停止不会回滚已修改的变量或已经送达的操作。

工作流子代理、普通子代理和它们的后代共享 [`agent.max_subagents`](configuration.md#agent)。设为 `0` 会隐藏 `workflow` 以及脚本中的 `subagent`、`wait`、`stop`，其余前台工具仍可使用。`pipeline` 和 `parallel` 每次最多接收 4,096 项，同时处理至多 `min(max_subagents, 32)` 项，处理完一项再补下一项。多阶段流程中的每次工具调用都要单独计数。

## 停止与资源限制

- **CLI**　按 Ctrl+C 中断脚本。首次尝试桌面调用后，Windows、macOS 与 X11 还会持续监听[停止快捷键](desktop-control.md#安全停止与人工接管)。桌面调用失败会结束整段 CLI 脚本。用户接管时，丢弃后续动作并等待新的指示。
- **Harness**　在 `/tasks` 或 `chh tasks` 中查看 `run` 和它的子任务。用 `/stop ID` 或 `chh stop ID` 单独停止脚本，主模型可以继续处理当前请求。省略 ID 会停止整组任务。脚本子代理的任务与报告保留在子会话中，主日志只保留关联信息、状态和计数。恢复会话不会重放脚本或复活句柄。
- **回执**　`calls` 统计脚本发起并已处理的工具调用，每次委托算一次。`executed` 累计直接批次中已确认完成的操作、批次末尾的观察和执行模型已确认的动作。独立的 `pointer`、`list-displays`、批注和子代理内部操作不计入 `executed`。`failed_index` 从 0 开始，指向出错批次中的动作。`partial:true` 提醒你检查未确认的影响。即使计数为 0，也应先检查目标再重试。

浏览器脚本提供 `AbortController`、`AbortSignal.abort()`、`AbortSignal.any()` 和 `AbortSignal.timeout(ms)`。用 `setTimeout(fn, ms, ...args)` 安排一次回调，用 `clearTimeout(id)` 撤销。每次最多有 64 个待触发的计时器，每个最长 300,000 毫秒。等待由 Rust 计时。脚本退出会丢弃剩余计时器，需要回调结果时请等待对应的 Promise。

每次运行的源码、输入和普通调用参数各限 128 KiB，返回 JSON 限 60 KiB。浏览器的请求正文、二进制文件、证书、存储状态、HAR、HTML、脚本与样式标签内容、截图比对等数据可以单独使用更大的额度。包含这些数据的调用按 JSON 编码后每次最多 12 MiB，大额调用并发合计最多 24 MiB。地址、选择器等其余参数仍限 128 KiB。最多发起 4,096 次工具调用，同时最多有 64 次未完成调用和 64 个尚未领取结果的工作流句柄。解释器的堆预算为 32 MiB，总步数上限为 1,000 万，连续计算限 1.5 秒。等待 Rust 工具返回的时间单独计算。大批量任务应尽早筛选、分批汇总，避免保留所有原始结果。

# 浏览器自动化

CyberHand 用 Rust 直接连接浏览器。CLI、Harness、脚本和 MCP 共用这套实现，无需额外安装 Node.js 或 Playwright 驱动。本机启动时需要 Chromium、Chrome、Edge、提供 Juggler 的 Firefox 或提供检查器管道的 WebKit。连接已有的 Playwright 服务端时，浏览器运行在服务端。

## 选用入口

| 任务 | 从哪里开始 | 运行范围 |
| --- | --- | --- |
| 分步观察、点击，或让模型逐步操作 | [`ch browser -s work open`](#第一次操作) | 同一控制者可跨命令复用命名会话。用 [`--browser-id`](#多个控制者和浏览器) 锁定具体实例 |
| 在当前标签上连续执行几步 | [`ch browser -s work run-code`](#脚本事件和文件) | 传入 `async page => …`，直接取得当前页面 |
| 编写可复用的自动化脚本 | [`ch run --file flow.js`](run.md#浏览器脚本) | 脚本可用顶层 `await` 和 `return`，可组合浏览器和桌面操作。加 `--browser-session work` 复用上述会话 |
| 让主模型按中间结果调度子代理 | [Harness 的 `run` 工具](run.md#动态工作流) | `workflow(async w => …)` 返回可等待、可停止的句柄。用 `w.browser` 隔离工作流创建的浏览器 |
| 给 MCP 客户端开放浏览器工具 | [`ch mcp --browser`](#mcp) | 默认按对话隔离。单独启动 `ch mcp` 只提供桌面观察工具 |
| 执行有夹具、断言和报告的用例 | [`ch test`](#运行测试) | 运行项目中的 JS 或 TS 测试。[测试代理 MCP](#测试代理-mcp) 还可在夹具就绪后暂停并操作页面 |
| 沿用已有的 Playwright 客户端 | [`ch run-driver`](#供本地-sdk-启动) 或 [`ch run-server`](#供-playwright-客户端连接) | 前者由本地 SDK 启动，后者通过回环 WebSocket 接受连接。已有服务端时，也可让 [CyberHand 连接它](#连接-playwright-服务器) |

### 从 Playwright 迁移

相同的命令或方法名不保证所有参数、事件顺序和返回格式都相同。先根据现有代码和调用方式选择入口。

| 已有用法 | 迁移时要检查的地方 |
| --- | --- |
| Playwright JS 或 TS 脚本 | [内置模块](run.md#复用-playwright-脚本)支持浏览器对象、`expect` 和部分 `path`、`url`、`buffer` 方法。本地模块和浏览器文件分别用 `--module-root`、`--browser-root` 授权。依赖 Node.js 文件、进程接口或其他 npm 包时，保留原运行环境，通过 [Playwright 通道](#供-playwright-客户端连接)连接 |
| Playwright Test | 含 `test()`、夹具或项目配置的文件用 `ch test` 执行。先用 `ch test --list` 检查用例收集和项目选择 |
| playwright-cli | 将命令放到 `ch browser` 后。默认输出 JSON，使用 `--raw` 可只取结果。自动发现的配置只提供部分默认值，初始化脚本、远程目标和注册共享需要[显式配置](#复用设置和初始登录态) |
| Playwright MCP | 用 `ch mcp --browser` 启动，以当前连接的 `tools/list` 确定可用工具。浏览器工具受[服务启动参数](#mcp)限制，页面脚本无法自行授予本机文件访问权限 |
| 本地 HTTPS 测试 | 原生浏览器和 Rust HTTP 请求保留证书验证。使用[指定来源的测试 CA](#双向-tls)，不接受全局 `ignoreHTTPSErrors: true` |

使用临时资料的多个任务可以复用同一预设，各自拥有独立标签和存储。需要已有登录态时，选择[加载初始状态](#复用设置和初始登录态)或[接入已打开的标签](#接入已打开的标签)。

## 第一次操作

默认无头启动，想看见窗口时加 `--headed`。以下示例使用同一个终端和工作目录。

```sh
ch browser open "data:text/html,<title>Demo</title><button>Save</button>"
ch browser snapshot --interactive
ch browser click "button"
ch browser run-code 'async page => await page.getByRole("button").innerText()'
ch browser close
```

只需要一个文件时，用前台命令启动独立浏览器。命令完成后释放实例，已有的命名会话保持原状。输出路径必须是已有目录中的新文件。

```sh
ch screenshot https://example.com page.png --full-page --wait-for-selector=h1
ch screenshot -b ff https://example.com page.jpg --viewport-size=1280,720 --save-har=page.har.zip
ch pdf https://example.com page.pdf --paper-format=A4 --wait-for-timeout=250
```

可以指定 `--preset`、`--config`、`--executable-path`、`--user-data-dir`、`--device`、`--channel`、`--lang`、`--timezone`、`--geolocation`、`--color-scheme` 和 `--user-agent`。浏览器可写 `cr`、`ff` 或 `wk`，PDF 需要 Chromium。使用 `--save-storage` 保存状态，`--load-storage` 加载状态。用 `--save-har-glob` 限制归档的 URL，普通 HAR 内嵌正文，ZIP 单独存放正文。存储状态和归档可能包含登录信息，妥善保管。敏感的 HTTP 认证和代理配置建议放在私有预设，避免出现在命令行记录中。

要在独立窗口操作页面，可用 `ch open [URL]`，或用 `ch cr`、`ch ff`、`ch wk` 直接选浏览器。关闭最后一个页面或在终端按 Ctrl+C 完成操作。需要保存归档或状态时，建议在窗口仍然打开时按 Ctrl+C。指定 `--headless --wait-for-timeout=2000` 可让无界面实例在导航后保留两秒。

```sh
ch codegen https://example.com --target=cyberhand -o flow.js
ch run --file flow.js
ch codegen https://example.com --test-id-attribute=data-key -o flow.spec.ts
ch test flow.spec.ts
```

`codegen` 显示私有录制面板。关闭面板、关闭最后一个页面或按 Ctrl+C 后输出代码，省略 `-o` 时在 JSON 的 `result.code` 中返回。默认生成 `playwright-test`，其他目标有 `cyberhand`、`javascript`、`python`、`python-async`、`python-pytest`、`java`、`java-junit`、`csharp`、`csharp-mstest`、`csharp-nunit`、`csharp-xunit`。其他语言的源码供各自的 SDK 使用。

选择 **Full program** 预览或复制完整程序，选 **Actions only** 只看操作。回放会保留命令行显式指定的设备、视口、语言、时区、配色、定位、用户代理和服务工作线程设置。设备会展开为参数，单独指定的参数优先。定位和自定义用户代理也会出现在源码中。来自预设和配置文件的设置不会自动导出。

录制时，独立标签会在同一个上下文中创建。由操作打开的弹窗通过该操作的弹窗事件取得，不重复导航。关闭标签后仍有其他已录制标签时，程序也会关闭对应标签。点 **Clear** 会一并重置标签编号。

回放前核对地址和输入。自动记录的起始地址仅限没有用户信息、查询串和片段的 HTTP(S) 地址。其余地址请自行补充。密码和文件使用占位符，普通表单的文本会进入源码。`cyberhand` 脚本使用 `args.secret`、`args.files` 和可选的 `args.preset`，外部 SDK 示例从 `TEST_SECRET`、`TEST_FILE` 取值。预设和资料目录不会写进代码。Rust 宿主在 `show_recorder` 后调用 `recorder_output` 取得句柄，以 `wait_closed()` 等待，用 `finish()` 停止并读取语句，或用 `finish_program()` 取得完整程序及操作数。

`snapshot` 给出可操作的引用。下一步可以直接 `click 引用`，也可以传 CSS、XPath 或角色定位器。页面变化后，传 `snapshot --since=快照ID` 查看差异。发生超时或引用失效时先重新观察，避免重复提交表单。

默认输出包含会话和实例信息的 JSON。用 `ch browser --raw eval "document.title"` 只输出命令结果。`find Save --max-results=3` 最多选三个命中项，并保留附近的节点和上级结构。需要限制包括上下文在内的总行数时另加 `--limit=N`。快照、查找和求值可以用 `--filename="<auto>"` 将结果写入临时文件，回执包含路径、字节数和内容类型。组合键既能传 JSON 数组，也能重复指定，如 `click button --modifiers=Shift --modifiers=Alt`。

`eval` 可以接收表达式、零参数函数或以目标元素为参数的函数。`--format=string` 在页面内执行 `String` 转换，`--format=json` 返回 JSON 文本，例如字符串会保留双引号。两者同样适用于 `--filename`。默认模式保留普通 JSON 值，遇到 `Map`、`Set`、大整数或循环引用时返回有大小限制的可读描述。多条语句请放进函数中再指定格式。MCP 的 `browser_evaluate` 使用相同的 `format` 值。

## 准备浏览器和技能

已有浏览器时直接启动即可。以下管理命令只在本地 CLI 提供。查看安装情况和安装计划都不会下载文件。

```sh
ch install --list
ch install chromium --dry-run
ch install-deps firefox --dry-run
ch browser install-browser chromium --no-shell
ch browser install-browser firefox --archive=firefox.zip
ch browser install --skills
```

`ch install` 和 `ch browser install-browser` 显式安装目标应用，省略名称时选择 Chromium、Firefox 和 WebKit。Chromium 默认包含完整浏览器和仅无头模式的 shell，可传 `--only-shell` 或 `--no-shell`。启动有界面窗口需要完整浏览器。可复用已有的 Playwright 缓存。`--force` 创建独立的新版本并切换后续启动，保留原版本供运行中的浏览器使用。安装位置在配置目录的 `browser/targets` 下。

使用可信来源的本地 ZIP 时指定一个目标和 `--archive`。可加 `--sha256=摘要` 核对单个压缩包。没有本地包时，安装命令从 Playwright 官方分发站获取指定版本的目标浏览器。普通启动和脚本不会触发下载。Debian 12、13 和 Ubuntu 22.04、24.04、26.04 可用 `--with-deps --dry-run` 查看系统包清单。去掉 `--dry-run` 会调用系统的 APT 安装这些包，需已有相应权限。Windows 不更改系统组件。

`ch install-deps [浏览器...]` 只处理系统依赖。Linux 下加 `--dry-run` 会用 APT 模拟安装，缺包或无法解析依赖时返回非零退出码。传 `ch install --with-deps --dry-run` 可离线查看计划。安装命令默认不显示进度条并保留已有版本，接受 `--no-progress` 和 `--no-remove`。

构建容器镜像时，`ch mark-docker-image "example/web:v%version%"` 会把兼容的 Playwright 协议版本和镜像名写入 `/ms-playwright/.docker-info`，供镜像内的客户端检查版本。可以用 `--output` 指定暂存路径。该命令只创建新的元数据文件，浏览器需要单独安装。

先用 `ch uninstall --dry-run` 查看当前选中的浏览器，`--all` 会包含保留的历史版本。去掉 `--dry-run` 即可卸载。只删除当前 CyberHand 配置目录中带安装凭据的版本，缺少凭据的目录列入 `unmanaged` 并保留。安装中或由 CyberHand 启动后仍在运行的浏览器会阻止卸载。浏览器资料、系统安装和 Playwright 缓存均保留。

`ch cli` 是 `ch browser` 的别名。`ch browser install` 初始化当前工作目录，`--skills` 另将内置的 `cyberhand-cli` 指南安装到 `.agents/skills`。可用 `--skills=claude` 改用 `.claude/skills`，加 `--global` 时只在用户主目录安装技能。已有的自定义技能不会被覆盖。

Chromium 系列可选已安装的 `chrome`、`chrome-beta`、`chrome-dev`、`chrome-canary`、`msedge`、`msedge-beta`、`msedge-dev` 和 `msedge-canary`。用 `ch browser install-browser --list` 查看当前机器可用的通道。例如 `ch browser open --browser=chrome-beta` 或 `await chromium.launch({channel: "msedge-dev"})`。预览版使用独立的自动资料目录。未安装指定通道时启动会报错。

## Firefox 与 WebKit

`--browser=firefox` 和 `--browser=webkit` 使用目标浏览器的原生检查器。可指定 `--executable` 绝对路径，也可复用本机已有的 Playwright 浏览器缓存。自动查找按 `PLAYWRIGHT_BROWSERS_PATH` 或系统默认缓存位置选择已安装的最高修订号。普通 Firefox 和 Safari 不提供这里使用的协议。自动查找不会下载浏览器。

```sh
ch browser -s fox open --browser=firefox "data:text/html,<button>Apply</button>"
ch browser -s fox click button
ch browser -s fox close
ch browser -s kit open --browser=webkit "data:text/html,<title>Kit</title>"
ch browser -s kit title
ch browser -s kit close
```

两个引擎使用独立管道，支持启动、导航、上下文、标签、页面求值、定位和输入、截图、弹窗、文件选择与下载。可以监听 HTTP 请求、响应和 WebSocket 数据帧，也可以用 `page.route()` 修改、拦截或模拟请求。响应正文保存在浏览器缓存中，缓存淘汰或渲染进程退出后可能无法读取。读取失败不会重新发送请求。扩展、CDP 接入、虚拟认证器和原生 JS/CSS 覆盖率需要 Chromium。应用插桩覆盖率可在三个引擎中使用。支持相应实验接口的 Firefox 和 Chromium 还可启用 [WebMCP](#webmcp)。不同引擎的自动持久目录独立，手动指定的资料目录必须与浏览器兼容，且同时只能由一个控制者打开。

Chromium 快照读取浏览器的原生无障碍树。Firefox 和 WebKit 的管道没有对应的完整树接口，CyberHand 在隔离环境中按 DOM、ARIA 和开放的 Shadow DOM 计算角色、名称和状态。因此文本分组、隐式角色和辅助技术实际读出的名称可能不同。两条路径的引用都绑定原节点，替换同名按钮后需要重新获取引用。

## 多个控制者和浏览器

关闭或撤销当前标签后，原生连接和 Playwright 连接都会清空选择。用 `ch browser tab-list` 确认目标，再用 `ch browser tab-select ID` 选择仍然有效的标签。保留的页面对象仍指向原来的标签。

两个独立的调用方可以把浏览器都叫作 `work`。如果它们在同一目录中运行，且宿主没有提供不同的对话标识，请分别指定一个稳定的控制者名称。

```sh
ch browser --controller review -s work open "data:text/html,<title>Review</title>"
ch browser --controller audit -s work open "data:text/html,<title>Audit</title>"
ch browser --controller review list --all
ch browser --controller review -s work title
ch run --browser-controller audit --browser-session work 'return await page.title()'
ch browser --controller review -s work close
ch browser --controller audit -s work title
ch browser --controller audit -s work close
```

| 标识 | 用途 |
| --- | --- |
| `controller` | 区分宿主和对话。CLI 的 `--controller` 覆盖 `CYBERHAND_BROWSER_CONTROLLER`。省略两者时优先用宿主的会话环境变量，最后用当前目录 |
| `session` | 控制者内部的浏览器名，默认 `default`。`-s` 或 `--browser-session` 覆盖 `CYBERHAND_BROWSER_SESSION` |
| `browserId` | 一次启动或连接的实例 UUID。用 `--browser-id=UUID` 锁定，关闭重开后旧值会报错 |
| `tab` | 本次连接中稳定的标签 ID。`tab-list` 查看，`--tab=ID` 直接定位。索引会随关闭、重排而变化 |
| 上下文 | 同一浏览器中的独立 Cookie、缓存和网站存储。`tab-new URL --isolated-context=buyer` 首次创建，之后同名复用，`context-close buyer` 销毁 |

`list` 只列当前控制者的浏览器。直接 CLI 的 `list --all` 还可查看同一 CLI 服务里的其他控制者及 `owned` 标志。`close-all` 只关闭自己的会话。CLI 控制者名用于防止误操作，同一系统用户可以主动指定相同名称，敏感任务需要系统账号隔离。

浏览器卡住时，用 `ch browser kill-all --dry-run` 查看当前控制者能强制停止的实例。去掉 `--dry-run` 会中断正在等待的操作，强制结束这些自有浏览器进程，录制和资料可能来不及保存。指定 `-s NAME` 时只处理该会话。跳过人工接管中的实例和所有外接连接。

Harness 给每个应用实例、对话、子代理和工作流分配独立标识。`chh status` 的 `browser_controller` 对应当前浮窗，`chh tasks` 的 `browsers` 列出控制者、会话名、预设、连接类型和实例 UUID。用 `chh stop UUID` 或在 `/tasks` 中停止选中的浏览器。接入已有浏览器时只断开授权。一个桌面仍由一个浮窗管理全局快捷键和麦克风。

## 复用设置和初始登录态

将以下内容保存到 [配置目录](configuration.md#配置目录) 下的 `browser.jsonc`。预设名可供 CLI、Harness 和启用浏览器的 MCP 选择。

```json
{
  "presets": {
    "reader": {
      "browser": {
        "browserName": "chromium",
        "isolated": true,
        "launchOptions": {"headless": true},
        "contextOptions": {
          "viewport": {"width": 1280, "height": 800},
          "locale": "zh-CN",
          "timezoneId": "Asia/Shanghai",
          "acceptDownloads": true
        }
      },
      "idleTimeout": 1800000
    }
  }
}
```

```sh
ch browser -s docs open --preset=reader
ch browser -s docs get-config
ch browser -s docs config-print
ch browser -s docs tab-new --isolated-context=another
ch browser -s docs close
```

用 `get-config` 查看常用设置，`config-print` 按 `browser.launchOptions`、`browser.contextOptions` 和 `timeouts` 分组列出当前会话的设置。两者都省略请求头、存储状态、证书和启动参数。

直接 CLI 还可以使用 `ch browser --config ./browser.json open` 或 `ch browser open --config=browser.ini`。没有指定配置文件时会查找当前目录的 `.playwright/cli.config.json`，用户主目录下的同名文件提供缺省值。自动发现只读取显示、设备、语言、时区、定位、操作和导航时限、空闲时限、控制台级别与快照边界等设置。程序路径、配置目录、代理、初始化代码和登录状态等需要显式配置。选择 `--preset` 后不合并自动发现的文件。

在显式文件或命名预设中，`sessionName` 为 `open` 选择会话名，`-s` 和 `CYBERHAND_BROWSER_SESSION` 优先。后续命令用 `-s` 指向该会话。`open` 可按配置接入现有浏览器，连接失败会返回错误。以下示例连接 Playwright 服务端，要求它提供独立上下文。

```json
{
  "sessionName": "review",
  "browser": {
    "isolated": true,
    "remoteEndpoint": {"endpoint": "ws://127.0.0.1:9010/project", "timeout": 10000}
  }
}
```

使用同一份文件执行 `ch browser attach --config=remote.json` 或 `ch browser connect --config=remote.json` 时，保留服务端现有的上下文和标签。空服务端可用 `ch browser -s review tab-new https://example.org --isolated-context=work` 建立第一个独立上下文。连接前会核对显式地址和配置，不能将握手头转发给不同目标。

`open` 和 `attach` 也可用 `browser.cdpEndpoint`、`browser.cdpHeaders` 和 `browser.cdpTimeout` 接入调试地址，或用顶层 `extension: true` 请求 Playwright 扩展授权。两种方式都会接入已有资料，不能搭配 `isolated: true`。对于本地启动的浏览器，可用 `network.allowedOrigins` 和 `network.blockedOrigins` 数组过滤网页与浏览器关联的 API 请求。外部连接无法应用这一限制，配置冲突时会拒绝打开。

`browser.bind` 设为标题字符串或 `true` 时会向本机 Playwright 客户端注册浏览器，`true` 使用会话名。同一台机器上能读取注册信息的客户端可以操作共享页面。只在允许共享时显式开启，`unbind` 或关闭会话会撤销注册。不能再次发布接入的 Playwright 服务端。

直接 CLI 的 `open`、`attach` 和 `connect` 可重复指定 `--init-script=FILE` 和 `--init-page=FILE`。显式配置和命名预设分别用 `browser.initScript` 和 `browser.initPage` 字符串数组，命令行同名选项替换该数组。命令行路径相对于当前目录，文件内的路径相对于配置文件。只加载可信代码。

```sh
ch browser -s docs open https://example.org --init-script=seed.js --init-page=setup.ts
ch browser -s docs tab-new https://example.org/help
```

`seed.js` 在新文档的网页脚本前执行，不会重跑已加载的文档。`setup.ts` 的默认导出函数接收 `{ page }`，在每个标签首次使用时运行一次。新开标签时先在空白页执行它，再访问指定地址。后续 CLI 命令、`browser run-code` 和 `run` 操作同一会话中的这个标签时，复用函数注册的回调和闭包。初始化模块不能借用 CLI 的文件权限。模块写法和限制见下文 MCP 的 `--init-page` 说明。

打开会话时可用 `--timeout-action`、`--timeout-navigation`、`--idle-timeout`、`--test-id-attribute`、`--snapshot-boxes` 和 `--console-level`。对应的 `PLAYWRIGHT_MCP_` 环境变量后缀为 `TIMEOUT_ACTION`、`TIMEOUT_NAVIGATION`、`IDLE_TIMEOUT`、`TEST_ID_ATTRIBUTE`、`SNAPSHOT_BOXES` 和 `CONSOLE_LEVEL`。命令行优先于环境变量，环境变量优先于文件。文件使用 `timeouts.action`、`timeouts.navigation`、`timeouts.idle`、`testIdAttribute`、`snapshot.boxes` 和 `console.level`。未设导航时限时沿用操作时限，单次命令的 `--timeout` 优先，单位为毫秒。

- 默认每次启动都使用临时数据目录。同一份预设可以同时启动多个独立浏览器。`idleTimeout` 为毫秒，`0` 关闭空闲回收。直接 CLI 启动的无头浏览器默认空闲 60 分钟后回收，有界面和外部连接默认不回收。通过脚本、Harness 或 MCP 打开的会话默认 30 分钟。
- 想让多个任务从同一个登录状态出发，可用 `state-save login.json --indexed-db` 导出，再给 `contextOptions` 增加 `"storageState": "login.json"`。新上下文在首次导航前加载一份副本。同一上下文再开标签会沿用当前状态，退出登录后不会自动恢复。`--session-storage` 可额外保存当前会话存储。
- 想原样沿用浏览器数据，可使用 `--persistent` 或设置 `isolated` 为 `false`。自动目录按控制者、会话和预设区分。Harness 重启、独立 MCP 服务都会产生新控制者。若要跨控制者重用同一目录，请给可信预设指定专用 `userDataDir`，或在直接 CLI 上使用 `--profile=目录`。同一目录同时只能有一个实例。不要指定日常浏览器正在使用的目录。
- 关闭持久会话后，`ch browser -s work delete-data --dry-run` 检查自动生成的资料是否存在、是否仍占用。去掉 `--dry-run` 才删除。沿用启动时的浏览器和预设参数。脚本创建的命名资料另传 `--profile-key=NAME`。指定过 `--profile` 或 `userDataDir` 的目录由使用者管理。
- `--config=文件` 直接接收预设的内容，外层无需 `presets`。配置中的相对路径按所在文件的目录解析。命令行参数中的路径按当前工作目录解析。可在 `launchOptions.executablePath` 指定浏览器路径。
- 登录态、HAR、网络日志和页面内容可能含有凭据。预设中的登录态会提供给能够选用该预设的调用者。请保管好配置目录和导出文件，避免把密钥放在命令行、控制者名称或模型消息中。

在预设的 `launchOptions` 里可用 `args` 添加浏览器开关，`env` 设置子进程环境变量，`ignoreDefaultArgs` 指定要省略的默认开关列表或用 `true` 省略全部可选默认开关。每项作为单独参数传给应用，不经过 shell。资料目录、调试端点、扩展、代理、窗口模式和沙箱由相应专用选项管理。启动总超时 `timeout` 默认 30000 毫秒，设为 0 取消总时限。协议握手和页面初始化仍有各自的时限。

```json
{
  "browser": {
    "launchOptions": {
      "channel": "chrome-beta",
      "args": ["--window-size=1280,900", "--mute-audio"],
      "env": {"LANG": "zh_CN.UTF-8"},
      "ignoreDefaultArgs": ["--disable-popup-blocking"],
      "timeout": 45000
    }
  }
}
```

直接 CLI 也可用 `--args`、`--env`、`--ignore-default-args` 传 JSON，用 `--timeout` 传毫秒数。脚本和工具可选择宿主预设，或在预设没有指定时传入常见的 Chromium 显示、语言和静音开关。其他进程参数、环境变量和默认开关变更需与宿主配置一致。配置值可能出现在操作系统进程信息中，避免写入敏感数据。

可以在预设的 `launchOptions` 下添加引擎设置，或者由主机直接传入 JSON。Firefox 的 `firefoxUserPrefs` 支持布尔值、字符串和有符号 32 位整数。WebKit 的 `webkitSettings` 还支持有限小数，可用的名称取决于浏览器构建。命令行按名称覆盖同一预设中的值。

```sh
ch browser open --browser=firefox --firefox-user-prefs='{"browser.tabs.warnOnClose":false}'
ch browser open --browser=webkit --webkit-settings='{"TabsToLinks":true}'
```

这些设置在启动时生效。Firefox 可能将偏好写入持久资料目录，隔离测试请使用临时资料。脚本、Harness 和 MCP 可选择宿主预设。脚本还可直接指定布尔型的 `webkitSettings.TabsToLinks` 及 Firefox 的 `dom.modelcontext.enabled` 和 `dom.modelcontext.testing.enabled`。其他偏好可能改变文件权限或代理，只能由宿主提供。Rust 嵌入使用 `Launch` 的 `firefox_user_prefs` 和 `webkit_settings`，值类型为 `BrowserPreference`。

在宿主预设的 `launchOptions.proxy` 中填写 `{"server":"localhost:3128","bypass":"localhost,127.0.0.1"}`，也可单独提供 `username` 和 `password`。新建的上下文继承启动代理。要单独设置一个上下文，使用 `browser.newContext({proxy: {server: "localhost:8080"}})`。页面和 `context.request` 使用同一份代理配置，页面的直连列表由浏览器解释。接入已有浏览器时只能为新建上下文设置代理。Windows WebKit 会在进程中共享网络代理，因此每个带代理的新上下文使用一个独立的 WebKit 进程，关闭上下文时释放。

### 在脚本中复用浏览器资料

`chromium`、`firefox` 和 `webkit` 都提供 `launchPersistentContext()`。关闭返回的上下文会关闭这次启动的浏览器。每次启动的实例 UUID 都不同。

```js
const ctx = await chromium.launchPersistentContext("orders", {preset: "shop"})
try {
    const tab = ctx.pages()[0] ?? await ctx.newPage()
    await tab.goto("/orders")
    return await tab.title()
} finally {
    await ctx.close()
}
```

将示例中的 `shop` 换成已配置 `baseURL` 的预设。首个参数传空字符串时使用临时目录。传普通名称时，Rust 按控制者、浏览器类型、预设和名称分配独立目录。同一控制者的后续脚本可以换会话名重开。显式声明 `isolated: true` 的预设不能用于保存资料。

脚本需要指定实际路径时，请先在可信预设中配置 `userDataDir`，首个参数传这个预设名或相同的绝对路径。脚本不能自行选择宿主的其他目录或可执行文件。`chromium.executablePath()` 等方法返回宿主发现的已安装浏览器路径，找不到安装时会报错。

要在后台打开新页，用 `await context.newPage({background: true})`，也可同时传入 `url`。CLI 用 `ch browser tab-new URL --background`，MCP 用 `browser_tabs` 的 `action: "new"` 和 `background: true`。新标签的 ID 在回执的 `tab` 中，当前选择保持不变。后续操作用新页句柄或明确传入该 ID。Rust 的 `Browser` 和 `PlaywrightBrowser` 都提供 `new_background_page`。

`browser.newPage()` 为单个新页面创建独立上下文，关闭该页也会释放上下文。要让多个标签共享资料，先调用 `browser.newContext()`，再用该上下文的 `newPage()` 创建各个标签。

批量任务可在同一浏览器连接上用 `newContextForReuse` 重复应用一份配置。每次只有一个可复用的上下文，普通 `newContext` 可同时使用。调用 `ctx.release()` 或 `browser.disconnectFromReusedContext()` 释放当前任务，旧的上下文和页面句柄随即失效。直接 `ctx.close()` 会销毁本次上下文。

```js
const options = {name: "case", viewport: {width: 1024, height: 720}}
for (const url of args.urls) {
    const ctx = await browser.newContextForReuse(options)
    try {
        const page = ctx.pages()[0] ?? await ctx.newPage()
        await page.goto(url)
        console.log(await page.title())
    } finally {
        await ctx.release()
    }
}
```

前一次释放时有页面且配置兼容，下一次会提供一个新的空白页。每次从配置的初始状态开始，Cookie、页面、路由和本地存储不在任务间传递。CyberHand 服务端按连接清理并复用隔离分区，清理失败就重新创建。原生直连和未声明按连接隔离的 Playwright 服务端会新建分区，避免另一个 Harness 正在使用的上下文受到重置。

CLI 使用 `context-new case --reuse` 和 `context-close case --release`。MCP 的 `browser_context_new` 和 `browser_context_close` 分别传入 `reuse: true` 和 `release: true`。Rust 入口为 `new_context_for_reuse` 和 `disconnect_from_reused_context`。

### 设备预设

`ch browser devices` 列出 207 个内置名称，无需安装或启动浏览器。设备数据来自 `microsoft/playwright` 的 `e37c015` 版本，来源与许可见 [LICENSE.devices](../crates/computer-use/LICENSE.devices)。设备只定义环境，每次启动仍有独立的浏览器身份和数据。设备中的 `defaultBrowserType` 是建议值，引擎由启动参数决定。

```sh
ch browser devices "iPhone 15"
ch browser -s phone open --browser=webkit --device="iPhone 15" https://example.org
ch browser -s phone get-config
ch browser -s phone close
ch browser -s small open --mobile --viewport-size=390x655
ch browser -s small close
```

`--mobile` 在 Chromium 系列使用 Pixel 10，在 WebKit 使用 iPhone 17。Firefox 需要明确的设备名称。`--mobile` 与 `--device` 互斥。设备适用于新启动的浏览器和新建上下文，不可用于 `attach`。命令行指定的设备替换预设中的设备设置，同一次调用显式指定的视口和 User-Agent 优先。未指定视口的独立浏览器默认使用 1280×720，传 `viewport: null` 使用浏览器窗口大小，此时不能指定像素比或启用移动布局。

```js
const phone = await browser.newContext({device: "Pixel 10"})
const sideways = await browser.newContext({
    ...devices["iPhone 15 landscape"], locale: "zh-CN"
})
const p = await phone.newPage("https://example.org")
const dimensions = await p.evaluate(() => [innerWidth, innerHeight, screen.width, screen.height])
await sideways.close()
await phone.close()
return dimensions
```

设备的 `viewport` 和 `screen` 分别表示可用视口与屏幕，单位均为 CSS 像素。没有移动视口声明的网页可能按 980 像素宽布局，再缩放显示。Firefox 的移动模式可能把屏幕尺寸报告为视口尺寸。用 `page.viewportSize()` 查看配置的视口，`reset-viewport` 恢复当前上下文的默认尺寸。

工作流可通过 `w.devices` 获取自己的设备配置。Harness 的 `browser` 工具支持 `devices` 操作和 `open` 的 `device`、`mobile` 参数。MCP 启动时可给 `ch mcp --browser` 增加 `--device`、`--mobile` 或 `--viewport-size`，默认值同时用于自动启动和 `browser_open`。`browser_devices` 可按 `name` 查询单项。Rust 嵌入者通过 `browser::devices()` 查询目录，用 `Browser::emulate_device` 在导航前应用到指定的自有上下文。

### 环境模拟与作用范围

`contextOptions` 和 `browser.newContext(options)` 接受 `locale`、`timezoneId`、`userAgent`、`viewport`、`screen`、`deviceScaleFactor`、`isMobile`、`hasTouch`、`colorScheme`、`reducedMotion`、`forcedColors`、`contrast`、`offline`、`javaScriptEnabled` 和 `bypassCSP`。上下文设置也适用于以后创建的标签。仅在需要测试的网站上启用 `bypassCSP`。

```js
const ctx = await browser.newContext({
    locale: "fr-FR", timezoneId: "Europe/Paris",
    viewport: {width: 640, height: 480}, deviceScaleFactor: 2, hasTouch: true
})
const p = await ctx.newPage("https://example.org")
await p.setViewportSize({width: 720, height: 520})
await p.emulateMedia({media: "print", reducedMotion: "reduce"})
await p.emulateMedia({media: null})
await ctx.setOffline(true)
const online = await p.evaluate(() => navigator.onLine)
await ctx.close()
return online
```

`setViewportSize` 保留像素比和触摸设置。媒体查询可以逐项设置，传 `null` 取消对应的模拟。用 `await ctx.setUserAgent(value)` 更新现有页面、新页面和 `ctx.request` 的标识。`browser.userAgent()` 仍返回浏览器的初始值。

`run` 首次访问已有会话后，可以同步读取 `browser.browserType().name()`、`browser.version()` 和 `browser.userAgent()`。如果需要先按引擎分支，可以先调用 `await browser.info()`。WebKit 测试浏览器缺少 Safari 版本号时使用原始 User-Agent 中的 AppleWebKit 版本。

CLI 使用 `--context-wide` 将设置应用于整个上下文。Firefox 的语言、时区、User-Agent、触摸、网页脚本和 CSP 开关，以及 WebKit 的语言设置都需要此范围。单独指定标签时，CyberHand 会拒绝可能连带改变其他标签的设置。

对自行启动的浏览器，`network-state-set offline` 和 MCP 的 `browser_network_state_set` 默认作用于当前上下文。切回 `online` 恢复网络。Chromium 支持用 `--tab=ID` 只切换一个标签。Firefox 和 WebKit 需要整个上下文。通过扩展共享的标签只允许单标签设置。

### 位置与网站权限

用 `await context.grantPermissions(["geolocation"], {origin: "https://example.org"})` 授权指定来源。省略 `origin` 会授权该上下文的所有网站。多次调用会合并同一来源的权限，调用 `await context.clearPermissions()` 清除整个上下文的授权。可用的权限名称取决于目标浏览器。扩展连接不能更改整个浏览器的权限。

授权和模拟位置是两个操作。用 `await context.setGeolocation({latitude: 31.2, longitude: 121.5, accuracy: 20})` 设置位置，精度以米为单位。传入 `null` 模拟“位置不可用”。命令行的对应操作是 `set-geolocation 31.2 121.5 20 --context-wide` 和 `clear-geolocation --context-wide`。Firefox 和 WebKit 的位置设置会影响同一上下文的所有标签，必须明确指定上下文范围。

WebKit 可能在文档内缓存最后的位置和授权决定。CyberHand 在页面内补充定位模拟，清除权限时停止已有的 `watchPosition` 监听，并拒绝过期的成功回调。重新授权后需要重新监听。网页可自行替换脚本接口，因此请只使用模拟坐标，处理不可信站点时关闭整个上下文以撤销访问。

### 复用网站存储

脚本中，`page.localStorage` 和 `page.sessionStorage` 都提供异步的 `items()`、`getItem(name)`、`setItem(name, value)`、`removeItem(name)` 和 `clear()`。切换标签后，已保存的句柄仍操作原标签，导航后随该标签切换来源。Rust 使用 `Page::local_storage()` 或 `Page::session_storage()` 获取 `WebStorage`。

`context.clearCookies({name: /^test-/, path: "/"})` 只清除同时符合名称和路径的 Cookie。名称、域和路径均接受完整字符串或正则表达式。脚本中的 `context.addCookies()` 和 `context.cookies()` 使用包含协议的站点字符串表示 `partitionKey`。原生状态文件保留浏览器提供的分区属性。

Chromium 支持读写分区 Cookie。Firefox 的 Juggler 以及 Windows 和 Linux 上的 WebKit 无法保留分区键，向这些引擎添加或导入分区 Cookie 会报错，防止原本隔离的 Cookie 变为普通 Cookie。

`context.storageState()` 默认导出 Cookie 和本地存储。添加 `{indexedDB: true, opfs: true}` 可保存数据库和网站私有文件系统。CLI 用 `state-save state.json --indexed-db --opfs`。MCP 的 `browser_storage_state` 支持同名布尔选项。即使已经换站或关页，独立浏览器也能从当前上下文访问过的顶层网站读取数据。扩展只读取授权的当前标签。

导出已关闭页面的存储时，CyberHand 在相同浏览器上下文新建临时页面，本地拦截导航并核对来源和页面标记。WebKit 的非持久上下文没有可用的私有文件系统，IndexedDB 也不能写入 Blob 或 File。向这些上下文恢复包含非空 `opfs` 或这两类记录的状态时，会在替换已有数据前返回错误。

```js
const state = await page.context().storageState({indexedDB: true, opfs: true})
const copy = await browser.newContext({storageState: state})
const initial = await copy.storageState({opfs: true})
await copy.setStorageState({cookies: [], origins: []})
await copy.close()
return initial.origins.length
```

新上下文会在返回前载入独立副本。显式调用 `setStorageState(state)` 或 `state-load FILE` 会替换上下文的 Cookie、已知网站的本地存储、IndexedDB、私有文件和虚拟测试凭据。不要在需要保留当前状态时调用。浏览器在恢复过程中出现错误时，部分数据可能已变更。可选的 `sessionStorage` 按标签恢复到首次访问相应网站的页面。

IndexedDB 状态保留版本、复合键、索引和空数据库。普通数据直接写成 JSON，循环引用、Map、Set、日期、正则、BigInt、特殊数字和二进制数组使用 `valueEncoded` 或 `keyEncoded`。导入也接受带显式引用编号的旧版 Playwright 状态。DataView、Blob 和 File 使用 CyberHand 扩展格式，其他工具可能无法读取。

网站私有目录的路径只在浏览器中解析。每次导出支持最多 512 个来源、16384 个目录或文件和 16 MiB 的 Base64 文件内容。所有来源的 IndexedDB 数据合计上限为 16 MiB，脚本回执和文件传输另受各入口的大小限制。Rust 嵌入者可使用 `Browser::storage_state`、`Browser::set_storage_state` 和 `StorageOptions`。

### 虚拟 WebAuthn 测试

仅在 CyberHand 启动的临时隔离浏览器中可用。持久目录、外部调试连接和扩展均拒绝此操作。用 `context.credentials.create("localhost")` 生成 P-256 测试凭据。调用 `install()` 前，页面仍使用原生环境。安装后，当前上下文的标签和后续弹窗使用虚拟认证器，注册测试通行密钥时应将对应页面置于前台。

```js
const ctx = await browser.newContext()
const fixture = await ctx.credentials.create("localhost")
await ctx.credentials.install()
const state = await ctx.storageState({credentials: true})
const copy = await browser.newContext({storageState: state})
await ctx.credentials.delete(fixture.id)
const matches = await copy.credentials.get({rpId: "localhost", id: fixture.id})
await ctx.close()
await copy.close()
return matches.length
```

恢复包含 `credentials` 的状态会自动安装虚拟认证器。每个上下文最多保留 128 个测试凭据。计数取自浏览器的签名结果，在 Chrome for Testing 159 中达到 4294967295 后会回到 0，与参考测试要求保持最大值的行为有差异。

CLI 可使用 `credentials-create localhost`、`credentials-install`、`credentials-get [域名]` 和 `credentials-delete ID`。MCP 用 `browser_credentials` 和对应的 `operation`。普通凭据命令只返回公开字段。脚本内的完整对象和显式 `state-save FILE --credentials` 导出包含测试私钥，请妥善保管，避免打印或提交。

## 接入已打开的标签

```sh
ch browser extension ./cyberhand-extension
ch browser -s live attach --extension=cyberhand --browser=chrome
ch browser -s live tab-list
ch browser -s live detach
```

第一条命令把内置扩展导出到一个新目录。在浏览器的扩展管理页开启开发者模式，加载这个目录。连接时核对控制者，选择要共享的标签，按需开启网络、文件和弹窗权限。可以在扩展里暂停、恢复或撤销。授权页使用一次性本地连接，不要转发授权地址。

如果已经安装官方 Playwright 扩展，可用 `ch browser -s live attach --extension=playwright --browser=chrome`，也可用 `attach --cdp=extension://chrome`。两种扩展都要求用户在浏览器里确认。连接标识保留控制者和会话名，另可通过 `x-playwright-extension-tab-group-color`、`x-playwright-extension-tab-group` 和 `x-playwright-extension-background` 指定分组颜色、是否分组和后台打开。

`attach --extension` 选择官方扩展，`--extension=chrome`、`--extension=msedge` 同时指定浏览器。默认 `detach` 保留标签。只有直接 CLI 可以用 `detach --close-tabs` 关闭该扩展连接当前获准操作的标签。人工接管期间、直接 CDP 和 Playwright 服务器连接均拒绝这项操作。

### 在 Selenium Grid 上启动 Chrome 或 Edge

已有 Selenium Grid 4 时，可让它分配独立浏览器。CyberHand 通过 Grid 返回的 `se:cdp` 地址直接控制浏览器。把下面的内容放入宿主的 `browser.jsonc`。

```json
{
  "presets": {
    "grid": {
      "channel": "chrome",
      "seleniumGrid": {
        "url": "http://127.0.0.1:4444",
        "capabilities": { "se:name": "checkout" }
      }
    }
  }
}
```

运行 `ch browser open --preset=grid`，或在脚本里用 `const b = await chromium.launch({preset:"grid"})`。Edge 选 `"channel": "msedge"`。每次启动单独分配，`close` 或 `await b.close()` 会等待 Grid 释放本次会话。Rust 嵌入者用 `Browser::launch_grid(SeleniumGrid::new(url), options)`。关闭 Tokio 运行时前应等待 `browser.close().await`。

也可以在启动客户端的环境中设置 `SELENIUM_REMOTE_URL`，可选 `SELENIUM_REMOTE_CAPABILITIES` 和 `SELENIUM_REMOTE_HEADERS` 均为 JSON 对象。预设中的 `seleniumGrid` 优先。脚本不能直接指定 Grid 地址和请求头。本机可执行文件和持久资料不会自动转发到 Grid。Rust 的 `Browser::launch` 始终在本机启动，需显式调用 `SeleniumGrid::from_env()` 才读取这些变量。

请只连接可信的 Grid。需要额外请求头时，在宿主的 `seleniumGrid.headers` 中配置。默认要求 CDP 与 Grid 同源。如果节点使用独立地址，在 `seleniumGrid.cdpOrigin` 中明确填写该节点的 HTTP(S) 来源，单独节点不会收到 Grid 请求头。旧节点返回 `debuggerAddress` 时也按来源核对。远程实例不共享本机文件系统，不能使用本机资料目录、扩展目录或浏览器进程环境。需要限制访问来源时请使用本机启动的浏览器。

### 通过 CDP 连接 Chromium

调试端点对整个浏览器拥有广泛权限。需要只共享部分标签时用上面的扩展。主机上的直接 CLI 可以用 `attach --cdp=http://127.0.0.1:9222` 或传入浏览器 WebSocket 地址。HTTP(S) 发现请求不跟随跳转，要求返回的 WebSocket 使用同一主机和端口并保留传输安全级别。代理公布了另一个地址时，直接配置可信的 WebSocket。

将已授权的端点放到配置目录的 `browser.jsonc` 中。脚本、Harness 和 MCP 通过预设名选择连接。只为允许这些调用者使用的浏览器添加预设。

```json
{
  "presets": {
    "lab": {
      "cdpEndpoint": "http://127.0.0.1:9222",
      "cdpHeaders": {"X-Client": "lab"}
    },
    "local": {
      "cdpEndpoint": "remote-debugging://chromium",
      "userDataDir": "./browser-lab"
    }
  }
}
```

`remote-debugging://chromium` 读取指定目录的 `DevToolsActivePort`，只连接该浏览器公布的端口。也支持 `chrome`、`msedge` 及对应的裸通道名。指定扩展资料目录时可用 `extension://chrome/Profile%201`。自定义目录和可执行文件路径需要主机配置。预设中的 `cdpHeaders` 同时用于发现和握手，脚本不能改写已配置的请求头或切换预设的地址。

```js
const live = await chromium.connectOverCDP({preset: "lab", noDefaults: true})
try {
  const shared = live.contexts()[0]
  const isolated = await live.newContext()
  const page = await isolated.newPage()
  await page.goto("https://example.org")
  return [shared.pages().length, await page.title()]
} finally {
  await live.close()
}
```

可用 `ch browser -s live attach --preset=lab --no-defaults`、MCP 的 `browser_attach` 或 Rust 的 `Browser::connect_over_cdp`。脚本也接受 `chromium.connectOverCDP(address, {preset: "lab"})`，地址必须匹配预设。每次接入产生独立的浏览器 ID。连接到同一端点的控制者共享默认资料及其中的标签，其他连接新建的隔离上下文不会出现在当前连接中。需要独立登录和缓存时用 `newContext()` 或独立的浏览器资料目录。关闭连接时保留原浏览器和默认标签。

也可以调用 `chromium.connectOverCDP(transport, options)` 或 `webkit.connectOverCDP(transport, options)`。前者接收浏览器级 CDP 消息，后者连接单个 Web Inspector 页面。适配器实现 `send(message)` 和 `close()`，可选实现 `open()`。连接时会先设置 `transport.onmessage` 和 `transport.onclose`，再调用 `open()`。把响应和事件按顺序交给 `onmessage(object)`，断开时调用 `onclose(reason)`。同一连接的协议回调内不要等待该连接上的其他页面操作。

脚本适配器仅在本次 `run` 内有效，不能附带连接预设、握手头或 `isLocal: true`，外部读写仍走宿主授权的工具。使用地址连接时支持旧选项 `wsEndpoint`，优先使用 `endpointURL`。Rust 宿主可实现 `CdpTransport`，调用 `Browser::connect_cdp_transport` 或 `Browser::connect_webkit_transport`。

`noDefaults: true` 跳过对默认上下文和它后续新标签的预设设置，新建的隔离上下文仍继承预设。启动或接入时指定 `slowMo` 或 `--slow-mo=300`，可以在输入和导航操作结束后增加相应毫秒数的观察时间。

需要多个控制者接入同一个本机浏览器并各自下载时，使用 `{isLocal: true, noDefaults: true}`，分别调用 `newContext()`。同名上下文的文件也互相隔离。显式启用 `isLocal: true` 且未指定 `noDefaults` 时还会接管共享资料的下载，直到断开。已经有 CyberHand 控制者管理它时会拒绝再次接管。远程连接和浏览器扩展不接管下载。

启动或接入时可用 `artifactsDir` 指定输出目录，`downloadsPath` 和 `tracesDir` 分别覆盖下载和追踪目录。CLI 对应 `--artifacts-dir`、`--downloads-path` 和 `--traces-dir`。脚本路径需要工作区授权，预设内的相对路径以配置文件为准。每个上下文会分配一个私有下载子目录，关闭后清理，需要保留的文件先调用 `download.saveAs()`。启用 `recordVideo` 且省略 `dir` 时，录像保留在 `artifactsDir` 中。

通过 HTTP 或 WebSocket 接入时，默认把上传和拖放的文件按块传给浏览器。单次合计上限 64 MiB，只支持普通文件。浏览器和 CyberHand 确实能访问相同路径时，用 `isLocal: true` 或 `--is-local` 直接交给浏览器读取。从本机资料目录接入默认使用本地路径。连接到本机端口也可能经过远程转发，请按实际的文件系统选择。脚本文件仍需工作区授权。

### 接入已打开的 WebKit 页面

在主机上指定受信任的 Web Inspector 调试端点。使用设备或宿主已经提供的 HTTP(S) 或 WebSocket 地址，CyberHand 不会安装设备代理或启动另一个浏览器。

```sh
ch browser -s phone attach --browser=webkit --cdp=http://127.0.0.1:9221
ch browser -s phone tab-list
ch browser -s phone snapshot
ch browser -s phone close
```

HTTP(S) 连接会读取端点下的 `/json`，接入列表中已有的页面，最多 32 个。发现和握手使用相同的来源检查和请求头规则。直接指定页面的 `ws://` 或 `wss://` 地址只接入该页。要接入后来打开的页面，请重新连接。关闭连接会保留应用和标签。显式调用 `page.close()` 会请求页面关窗，应用可以拒绝关窗。

脚本、Harness 和 MCP 只可选择宿主授权的端点。在 `browser.jsonc` 的 `presets` 下添加名为 `phone` 的预设，设置 `"browserName": "webkit"` 和 `"cdpEndpoint": "http://127.0.0.1:9221"`。MCP 调用 `browser_attach` 时传入 `browser: "webkit"` 和 `preset: "phone"`。

```js
const views = await webkit.connectOverCDP({preset: "phone"})
try {
  const pages = views.contexts()[0].pages()
  return await Promise.all(pages.map(page => page.title()))
} finally {
  await views.close()
}
```

Rust 使用 `Browser::connect_webkit(endpoint, CdpOptions::default()).await?`。接口名称沿用 Playwright 的脚本习惯，实际通信使用 Web Inspector 的页面协议。

页面协议可用于主框架导航、定位、表单操作、求值、回调、网络拦截和截图。WebKit 限制顶层 `data:` 跳转，CyberHand 在新的不透明来源中加载这类内容，最终地址为临时 `blob:` URL。输入通过页面合成事件，无法满足要求 `isTrusted` 的网站。定位和脚本共享页面环境，只连接可信应用。上下文 Cookie 操作限于发现顺序中首个仍连接页面可见的范围。不支持新建标签、私有上下文、原生录屏、隔离环境录制或本地文件路径共享。需要独立资料和完整控制时，使用 `webkit.launch()`。

### 操作 Electron 测试应用

把测试应用写入配置目录的 `browser.jsonc`。应用使用自己的 Electron 运行时。每次启动都分配独立的临时资料目录。可执行文件和工作目录相对于配置目录解析，应用参数相对于工作目录解释。普通浏览器预设不能启动 Electron 应用。

```json
{
  "presets": {
    "shop": {
      "electron": {
        "executablePath": "C:/apps/electron/electron.exe",
        "cwd": "C:/projects/shop",
        "args": ["main.cjs"],
        "env": {"APP_MODE": "test"}
      }
    }
  }
}
```

脚本可以选择预设，不能更改可执行文件、参数、工作目录和环境。应用需要支持主进程检查器和 Chromium 的调试端口。不要在宿主参数中指定自己的调试地址或用户资料目录。应用仍可自行访问系统文件或修改自己的资料路径，请仅运行可信应用。

```js
const app = await _electron.launch({preset: "shop"})
try {
    const page = await app.firstWindow({timeout: 10000})
    await page.getByRole("button", {name: "结账"}).click()
    return {pid: app.process().pid, title: await page.title()}
} finally {
    await app.close()
}
```

在测试文件中可用 `import {test, _electron} from "@playwright/test"`。`app.context()`、`app.windows()` 返回当前上下文和已知窗口。创建新窗口前先登记 `app.waitForEvent("window")`，应用退出时可等待 `close`。`process()` 返回只读 PID。脚本启动的应用随所属运行结束而关闭。需要跨命令控制页面时，可直接用 `ch browser open --electron --preset=shop` 启动，用 `ch browser close` 退出。

默认只允许操作页面。**主进程求值具有应用的系统权限**，可以访问文件、网络和本机进程。仅在专供可信脚本使用的配置目录中给该预设的 `electron` 对象增加 `"allowMainProcess": true`。这会启用 `app.evaluate(({app}) => app.getVersion())`、`app.evaluateHandle()`、`await app.browserWindow(page)` 和 `console` 事件。主进程句柄不能传给另一个应用或渲染进程。用完后通过 `dispose()` 释放。

Rust 宿主通过 `Browser::launch_electron(ElectronLaunch)` 启动应用，使用 `first_electron_window` 获取窗口，使用 `page(Some(&tab.id))` 取得页面。显式开启 `allow_main_process` 后可通过 `electron_evaluate` 传递 JSON 参数。应用与浏览器的关闭都由 `Browser::close` 负责。

### 操作 Android 测试设备

`_android` 连接本机已经获准访问测试设备的 ADB 服务。在配置目录的 `browser.jsonc` 中按序列号授权。只使用专门用于测试的手机或模拟器。默认端口是 5037。脚本可以选择预设，不能更换服务或扩大权限。

```json
{
  "presets": {
    "android": {
      "android": {
        "serial": "emulator-5554",
        "webViews": ["example.shop"],
        "screenshot": true
      }
    }
  }
}
```

```js
const [device] = await _android.devices()
if (!device) throw Error("测试设备未连接")
try {
    const view = await device.webView({pkg: "example.shop"}, {timeout: 5000})
    const page = await view.page()
    await page.getByRole("button", {name: "保存"}).click()
    return [device.model(), await page.title()]
} finally {
    await device.close()
}
```

应用须主动开启 WebView 调试。已有视图可用 `device.webViews()` 枚举。无法按进程名识别时可在预设中用 `socketNames` 指定完整调试套接字名，再用 `device.webView({socketName})` 获取。页面通过设备上的套接字连接，不开放主机调试端口。`device.screenshot()` 返回设备屏幕的 PNG，`page.screenshot()` 只截页面。文件读写遵循当前工作区授权。

`_android.devices({preset: "lab"})` 使用指定预设。`android` 可填多个设备配置组成的数组。当前运行持有设备，在同一 CyberHand 配置目录内其他控制者无法同时使用。关闭设备或结束运行时释放连接。重新连接的设备需要新句柄。Rust 应用使用 `browser::android::AndroidDevice::find(AndroidOptions)`，调用 `web_views` 和 `connect_to_web_view` 后得到普通 `Browser`。

在预设的 `android` 内加入 `"browser": {}` 后可用 `await device.launchBrowser({colorScheme: "dark"})` 启动 Android Chrome。返回的上下文支持 `pages()`、`newPage()` 和 `close()`。浏览器须允许读取设备端命令行文件。可在 `browser` 内指定 `pkg`、`args` 和 `proxy`。脚本传入这些参数时必须与预设一致。默认包名为 `com.android.chrome`，遇到正在运行的应用会报错。仅在可丢弃的测试环境中用 `"restart": true` 明确允许强制重启这个包。已有命令行文件不会被覆盖。关闭上下文会断开调试连接，应用资料留在设备上。

设备命令和文件传送默认关闭。只为受信任的运行环境开放所需项目。

- `shell` 和 `open` 数组分别列出 `device.shell(command)` 和 `device.open(command)` 允许的完整字符串。后者返回可写的数据流，授权交互式命令会一并授予其接受输入的能力。
- `push` 数组列出 `device.push(file, destination)` 可写的完整测试文件路径，仅允许 `/data/local/tmp/` 的直接子文件。写入可覆盖同名文件。
- `installApks` 将每个获准测试 APK 的小写 SHA-256 摘要映射到安装参数数组。`device.installApk(file)` 使用这组参数。文件可用授权路径或 `Uint8Array` 表示。

#### 原生控件和触摸

在设备配置中增加 `"ui": ["example.shop"]`，授权读取这些测试应用在前台的无障碍树并向设备发送输入。只在独立测试设备上开启。授权应用可以改变前台窗口，系统按键和屏幕坐标也可能影响别的应用。需要额外的设备隔离时请使用单独的模拟器。

```js
const [device] = await _android.devices()
try {
    const form = {res: "example.shop:id/checkout"}
    await device.wait({ ...form, hasDescendant: {selector: {text: /保存/}, maxDepth: 3} })
    await device.fill({res: "example.shop:id/name"}, "示例")
    await device.tap({text: "保存", enabled: true})
    await device.wait(form, {state: "gone", timeout: 5000})
    return await device.snapshot()
} finally {
    await device.close()
}
```

`snapshot()` 立即读取当前树，没有匹配范围时返回 `null`。`info(selector)` 等待并返回首个匹配控件及其子树。字符串精确匹配，正则表达式使用 Rust 正则语法。支持 `text`、`desc`、`res`、`clazz`、`pkg`、从零开始的 `depth`、布尔状态、`hasChild` 和 `hasDescendant`。`mixed` 表示三态复选框的部分选中。密码字段省略文本。单次读取最多 4096 个节点，深度上限为 64，单项文本最多 4096 个 UTF-16 编码单元。

控件支持 `fill`、`press`、`tap`、`longTap`、`drag`、`fling`、`swipe`、`scroll`、`pinchOpen` 和 `pinchClose`。距离用控件尺寸的比例表示，速度单位是像素每秒。`device.input` 提供 `type`、`press`、`tap`、`swipe` 和 `drag`，使用屏幕像素，每步 5 毫秒。等待可用 `setDefaultTimeout(ms)` 或单次 `timeout` 指定。单次设备通信和手势仍有 30 秒上限。

原生控件需要 Android 8.0 及以上系统提供相应的 shell 无障碍接口。首次使用时在设备临时目录加载内嵌的 `display.dex`，通过创建它的 ADB 连接通信，不安装 APK。连接结束时释放系统接口并清理临时文件。限制 `app_process` 或不提供系统构造函数的设备会拒绝该功能。仅操作 WebView 时无需此授权。

开发者可在 `crates/computer-use/src/browser/android` 目录用 JDK 21、Android SDK 36 和 Build Tools 36.0.0 重建并比较字节码。以下命令使用新的临时目录，普通 Rust 构建直接嵌入已提交的资源。

```sh
out=$(mktemp -d)
jar="$ANDROID_HOME/platforms/android-36/android.jar"
javac --release 8 -encoding UTF-8 -g:none -cp "$jar" -d "$out" Display.java
java -cp "$ANDROID_HOME/build-tools/36.0.0/lib/d8.jar" com.android.tools.r8.D8 \
    --release --min-api 26 --lib "$jar" --output "$out" "$out/org/cyberhand/Display.class"
cmp "$out/classes.dex" display.dex
```

#### 向 Playwright 客户端提供设备

需要让另一个客户端连接时，在预设中与 `android` 并列写入 `"androidServer": {}`。用 `const server = await _android.launchServer({deviceSerialNumber: "emulator-5554"})` 启动，`server.wsEndpoint()` 返回临时回环地址。Rust 应用可以使用 `AndroidServer::launch(device, options)`。同时只接待一个客户端，断开后可重新连接。调用 `await server.close()` 或结束所属运行会撤销服务。只需传入 `preset` 即可更换已授权的配置。

地址持有者可以使用预设授予的全部设备操作。不要将地址传入网页或共享日志。默认随机分配端口和路径。需要固定值时由宿主在 `androidServer` 中写入 `host`、`port` 和 `wsPath`，只支持回环地址。启动服务与直接使用设备互斥。

用 `await _android.connect(server.wsEndpoint())` 接入本次运行发布的设备。关闭客户端只断开这条连接，服务端可以接受新连接。每个 WebView 和测试浏览器有自己的页面、事件和回调。Rust 应用可以用 `AndroidServer::connect` 或 `PlaywrightAndroidDevice::connect`。

连接外部 Playwright 服务时，在宿主预设中配置 `androidConnect`。使用 WSS 或数字回环地址。脚本中的地址和可选请求头须与预设一致，`timeout` 和 `slowMo` 以毫秒为单位。

```json
{
  "presets": {
    "phone": {
      "androidConnect": {
        "wsEndpoint": "ws://127.0.0.1:9010/test-device",
        "device": { "serial": "emulator-5554", "webViews": ["org.example.test"] }
      }
    }
  }
}
```

```js
const d = await _android.connect("ws://127.0.0.1:9010/test-device", {preset: "phone"})
try {
  const view = await d.webView({pkg: "org.example.test"})
  return await (await view.page()).title()
} finally {
  await d.close()
}
```

可在 `androidConnect` 下指定 `wsHeaders`。设备授权沿用本机预设中的文件、命令、截图和 WebView 列表。外部服务自行操作设备，因此不接受 `host`、`port` 和按包名限制的 `ui`。仅对可信且可丢弃的测试设备启用 `androidConnect.allowDeviceUi`，这会允许整台设备的原生输入和控件读取。外部服务启动浏览器可能重启对应应用并替换设备命令行文件，须显式设置 `device.browser.restart`。

### 连接 Playwright 服务器

宿主在 `browser.jsonc` 的 `presets` 下配置命名预设，例如给 `lab` 设置 `browserName`、`wsEndpoint` 和 `contextOptions`。需要握手请求头时在同一预设使用 `wsHeaders`。每个新建的上下文独立应用这些默认设置。可以直接用 `tab-new URL --isolated-context=review` 创建首个页面，之后在同一连接中再次指定这个名称会复用该上下文。借用已打开的上下文会保留其原有设置和页面。

```sh
ch browser -s guest connect --preset=lab
ch browser -s guest context-new review
ch browser -s guest tab-new https://example.org --isolated-context=review
ch browser -s guest snapshot --interactive
ch browser -s guest detach
```

本地命令行也可直接传入 `connect ENDPOINT --browser=firefox` 或 `attach --endpoint=ENDPOINT --browser=firefox`。脚本可用 `firefox.connect({preset:"lab"})`。如同时指定地址，它必须与预设完全一致。脚本不能覆写握手请求头。Harness 使用 `connect` 操作，MCP 使用 `browser_connect`。没有共享页面的服务器初始返回零个上下文。用 `browser_context_new` 创建命名上下文，再用 `browser_tabs` 的 `new` 操作和 `isolatedContext` 打开页面。

对按连接启动浏览器的服务器，在端点预设中单独配置 `"wsLaunchOptions": {"headless":true,"timeout":15000}`。本机 `launchOptions` 不会转发。可执行文件和目录均指服务端路径，是否接受由服务端决定。直接命令行可用 `connect ENDPOINT --launch-options='{"headless":true}'`，不要同时在地址的 `launch-options` 查询参数中重复设置。Rust 使用 `ConnectOptions::launch_options`。

脚本、Harness 和 `browser_connect` 在预设未指定远端启动参数时可通过 `launchOptions` 指定 `headless`、`channel`、`timeout` 和 `slowMo`。预设已配置时，省略该字段即可使用预设，显式传入必须与预设完全一致。

同一控制者在同一次 `run` 中发布的端点可直接使用。下面两个连接可以重复使用同一个上下文名，登录状态互相独立。

```js
const server = await chromium.launchServer()
try {
    const a = await chromium.connect(server.wsEndpoint())
    const b = await chromium.connect({wsEndpoint: server.wsEndpoint()})
    const left = await a.newContext({name: "review"})
    const right = await b.newContext({name: "review"})
    const p = await left.newPage()
    await p.setContent("<button>Approve</button>")
    const view = await p.find("Approve", {interactive: true})
    await p.locator(view.nodes[0].ref).click()
    await a.close()
    const remaining = right.pages().length
    await b.close()
    return remaining
} finally {
    await server.close()
}
```

远端快照支持与本地相同的搜索、筛选、限制和差异计算。元素引用仅在取样的标签和文档内有效。页面或子框架导航后需要重新取样。文件上传传输授权后的文件内容，单次合计上限 10 MiB。

连接按客户端启动浏览器的 Playwright 服务端时，可以让远程浏览器访问本机测试站点。例如在 `wsEndpoint` 所在预设加上 `"exposeNetwork": "local.playwright:3000"` 后，浏览器访问 `http://local.playwright:3000/` 会连到客户端的本机 3000 端口。也可在本地命令行用 `connect ENDPOINT --expose-network=local.playwright:3000`，或由 Rust 宿主设置 `ConnectOptions::expose_network`。

规则用逗号分隔，可带端口，支持域名、`*.dev.test`、IPv4、方括号内的 IPv6、`<loopback>` 和 `*`。这项授权让对端通过客户端建立 TCP 连接。请只指定测试所需的主机和端口。`*` 会授权整个客户端可达网络。规则只控制转发，远程浏览器仍能使用服务端自己的网络。

默认不转发。只允许 WSS 或回环 IP 上的 WebSocket，服务端须提供转发通道。CyberHand 的 `run-server` 默认模式提供这项通道。它为每个浏览器分配独立的回环代理和临时凭据，在收到客户端授权后转发指定的测试服务，未匹配的请求从服务端连接。启动时不要另配代理。上下文单独配置的代理会替换启动代理。`--mode=extension`、`launch-server` 和 `bind` 会复用浏览器，不提供这项通道。脚本使用预设授权，可传入完全相同的规则或 `exposeNetwork: ""` 取消本次转发。每条连接最多同时转发 32 个套接字，断开时全部关闭。

#### Rust 接口

用 `Browser::connect_playwright` 连接受信任的 Playwright 1.67 通道端点。支持 WS(S)、Windows 本地命名管道以及 macOS 和 Linux 的 Unix 套接字。引擎必须与服务器一致。与本地启动相同，凭浏览器和标签 ID 选择目标。两个客户端连接同一服务时各自持有独立的 ID。关闭连接会保留宿主浏览器。

```rust
use cyberhand_computer_use::browser::{Browser, ConnectOptions, Engine, Locator};

async fn inspect(endpoint: &str) -> anyhow::Result<String> {
    let mut browser = Browser::connect_playwright(endpoint, ConnectOptions {
        browser: Engine::Chromium,
        ..Default::default()
    }).await?;
    browser.new_context("review").await?;
    let tab = browser.new_page(Some("review")).await?;
    let page = browser.page(Some(&tab))?;
    page.goto("data:text/html,<title>Review</title><input>").await?;
    page.fill(&Locator::css("input"), "ready").await?;
    let title = page.title().await?;
    browser.close().await?;
    Ok(title)
}
```

### 供本地 SDK 启动

语言绑定可以启动 `ch run-driver`，在标准输入输出上传递 Playwright 通道消息。每帧是四字节小端长度和对应字节数的 UTF-8 JSON，最多 64 MiB。第一条消息是根对象的 `initialize`，返回浏览器类型和设备目录。可从同一管道多次启动浏览器、创建持久上下文，或通过 `connectOverCDP` 接入 Chromium、WebKit。`browserType.connect()` 可以通过驱动转接 Playwright WebSocket 或本机管道，WebSocket 支持 `exposeNetwork`。也可以直接用 `request.newContext()` 发出 HTTP 请求、读取响应和管理 Cookie，无需先启动浏览器。关闭输入时会释放所有连接并关闭驱动启动的浏览器。Rust 宿主可将自己的消息传输对象传给 `run_playwright_driver`。

本地 SDK 的 `chromium.connectOverCDP()` 也接受裸通道名、`remote-debugging://chrome?userDataDir=...` 和 `extension://chrome/Profile%201`。扩展默认选 Playwright，传 `headers: {"x-cyberhand-extension":"cyberhand"}` 可选 CyberHand。两者均在浏览器中确认共享范围。扩展地址可以用 `executablePath` 明确指定程序，目录和程序都要求绝对路径。只把可信的本机输入传给驱动。

Chromium 接入时可用 `maxPageAttachTime` 限制等待已有标签初始化的毫秒数。超时后先返回已就绪的页面，其余标签通过上下文的 `page` 事件到达。`isWebView: true` 会在主脚本环境缺失时请求 WebView 重新发送，Android 的 `connectToWebView` 自动执行此检查。

本地 SDK 的 `browser.bind(title, options)` 返回 `{endpoint}`，可交给另一客户端的 `browserType.connect(endpoint)`。默认使用本机管道，指定 `host` 或 `port` 时使用回环 WebSocket。只共享发布时已有的普通上下文，复用中的测试上下文和之后创建的上下文保持私有。借用端不能再次发布。`browser.unbind()` 会断开借用端，保留原页面。`workspaceDir` 和 `metadata` 仅作描述，驱动不会自动登记名称。

本地 SDK 可用 `setInputFiles` 上传文件或目录，用 `download.path()` 和 `download.saveAs()` 读取及保存下载。录像选项 `recordVideo.dir` 指定输出目录，`video.path()` 在页面关闭前也能返回预定文件名。要在页面关闭后读取完整录像，可以先调用 `video.saveAs()`，再关闭页面并等待保存完成。通过网络连接时用 `saveAs()` 把文件传到客户端。

SDK 可使用 `tracing.start()`、`tracing.stop({path})`、`tracing.startHar()` 和 `routeFromHAR()`。浏览器上下文和独立请求都可以保存 HAR。单个归档的解包内容上限为 64 MiB，单独的 HAR 附件目录放在清单所在目录内。驱动保留调用栈中的文件名，只读取调用方显式列入 `additionalSources` 的源码。

本地 SDK 启动的浏览器分别读取 `handleSIGINT`、`handleSIGTERM` 和 `handleSIGHUP`，默认开启。Windows 转发 Ctrl+C，Linux 转发这三种信号。`launch-server` 和 `run-server` 从本机启动配置读取这些开关。信号只作用于已在启动或运行的自有实例。外部接入的浏览器不在此列，关闭父进程管道和宿主停止仍会结束本次任务。嵌入端用 `DriverSignals::serve` 主动转发通知，库本身不注册进程级信号处理器。

本地 SDK 的 `_electron.launch({executablePath, args, cwd, env})` 需要提供 Electron 可执行文件，应用使用临时资料目录。可通过 `firstWindow()`、`windows()` 和 `browserWindow(page)` 操作窗口，用 `evaluate()`、`evaluateHandle()` 和 `console` 事件访问主进程。主进程代码具有应用的系统权限，不能使用不可信的脚本。标准管道不会把操作系统的子进程对象传给 SDK。

如需使用 `_android.devices()`，用 `ch run-driver --android-preset=android` 选择本机配置的设备预设。未指定时设备列表为空，不会访问 ADB。驱动在运行期间占用预设中列出的设备，沿用脚本的设备锁和授权列表。多次枚举会复用在线设备，断开后需要重新获取设备对象。支持 ADB 进程通知时，WebView 列表会在进程变化后刷新。宿主 Rust 接口为 `run_playwright_driver_with_android`。

只允许可信的本机父进程访问这条管道。它具有选择程序、环境、资料目录、调试端点和文件的权限。请勿直接转发网页、模型或网络连接的输入。该接口按通道消息互通，绑定自带的驱动查找和版本选择仍由调用方配置。

### 供 Playwright 客户端连接

需要让外部客户端创建独立页面时，启动一个本机服务器。将首次返回的 `result.endpoint` 交给受信任的 Playwright 客户端，使用同一浏览器类型的 `connect` 连接。地址本身授予控制权，请勿放入公开日志或网页。普通会话列表和 `server-status` 不返回地址。

```sh
ch browser -s lab launch-server --browser=chromium --port=0
ch browser -s lab server-status
ch browser -s lab server-close
```

每条连接只能看到自己新建的上下文。断线会关闭这些上下文，其他连接可以继续工作。连接期间不计入会话空闲时间。`server-kill` 只适用于独立启动的服务器。

如果要由外部程序管理服务器的生命周期，可以直接启动前台进程。保持标准输入打开，关闭标准输入或按 Ctrl+C 会停止监听并回收浏览器。标准输出只写一行连接信息。

```sh
ch run-server --port=0 --max-clients=4
ch launch-server --browser=chromium --config=browser.json
```

- `run-server` 启动后输出 `Listening on ws://...`。每个连接使用独立进程和临时资料，断开后关闭。默认按客户端选择 Chromium、Firefox 或 WebKit。用 `--browser` 或 `--config` 限定一个引擎，配置文件用本机浏览器配置格式。可用 `--host`、`--port`、`--path`、`--allowed-hosts`、`--max-clients` 和 `--artifacts-dir`。默认最多 16 条并发连接，超出时在系统监听队列中等待。
- `launch-server` 先启动一个浏览器，直接输出 WebSocket 地址。连接共享进程，各自创建私有上下文。配置文件也接受平铺的启动参数和 `host`、`port`、`wsPath`、`allowedHosts`。
- 两者都只监听回环地址，默认使用随机路径。自定义路径后同机知道地址的程序就能连接。`run-server` 从请求头或查询参数 `browser` 和 `launch-options` 读取引擎和启动设置，只接受通道、无头模式、较短的启动超时、操作延迟和宿主未指定的代理。客户端不能选择服务端可执行文件、参数、环境、资料或产物目录。

需要在多个测试工作进程间复用同一个浏览器时，用 `ch run-server --mode=extension`。普通连接排队使用同一通道的浏览器，每次从空的上下文列表开始，断开时关闭自己的上下文。调试客户端用 `chromium.connect(endpoint + "?connect=first")` 可以同时接入同一引擎的第一个浏览器，查看并操作正在测试的页面。调试连接自行创建的上下文有打开的页面时会保留到显式关闭或服务器退出。空上下文、带录像或客户端证书的上下文在创建者断开后回收。复用时在宿主设置启动代理。

通过反向代理连接时可在服务器配置或 `chromium.launchServer({allowedHosts:["proxy.example:3000"]})` 指定允许的 HTTP Host 值。使用 `ch browser launch-server` 时传 `--allowed-hosts=proxy.example:3000`。名单替换默认的监听地址，端口必须匹配，`*` 接受任意 Host。服务器仍只监听回环地址，保留 WebSocket 路径和 Origin 检查。

`launch-server` 和 `run-server` 的配置也接受 `seleniumGrid`。`run-server` 默认每次连接单独分配，扩展模式复用已有会话。Grid 节点无法使用宿主的回环转发，因此不支持 `exposeNetwork`。

编辑器可以连接同一端点的 `?debug-controller`，使用 `DebugController` 通道查看页面数量、选取元素、录制测试、高亮定位器或 ARIA 模板、恢复暂停。每个服务只允许一个调试控制者。录制支持自定义测试 ID 属性和 `generateAutoExpect`，在两次输入之间发现新增的可见控件时生成断言。没有页面时会创建临时预览页，普通工作者复用时取得新的空白页。断开调试连接会释放它触发的暂停。`kill` 会关闭整个服务和其托管的浏览器，只有可信客户端才能获得此地址。

此模式会把检查所有页面的权限交给持有端点的人。需要隔离的 Harness 请分别启动服务，或使用默认模式。Rust 用 `PlaywrightServerMode::Extension` 选择复用模式。

Rust 宿主可用 `PlaywrightServer::listen(PlaywrightServerOptions::default())` 按需启动进程，或用 `BrowserServer::launch` 预先启动一个进程。用 `ws_endpoint()` 取得地址并在结束时等待 `close()`。

已有会话可以用 `ch browser bind "审阅页面"` 共享当前资料和已经打开的上下文。默认使用本地管道，指定 `--port=0` 时使用随机回环端口。绑定后创建的上下文保持私有，关闭已共享的上下文后复用同名也不会自动共享。用 `--isolated` 仅允许客户端创建独立上下文。`ch browser unbind` 断开访客并保留原浏览器。审阅窗口接管输入时也会断开访客。

同一 CLI 控制者可以用 `ch browser -s guest attach "审阅页面"` 按绑定名接入。未指定会话时，绑定名也用作新会话名。`list` 只显示自己的绑定名，不显示接入地址。同名绑定需要显式传入端点。脚本和其他控制者不能通过绑定名接入。

脚本可调用 `chromium.launchServer()`、`firefox.launchServer()`、`webkit.launchServer()`、`browser.bind(title, options)` 和 `browser.unbind()`。服务器句柄提供 `wsEndpoint()`、`close()`、`kill()` 和关闭事件，`process()` 只返回只读进程号。脚本退出或取消时释放它创建的端点。需要跨脚本访问时，由 CLI 或宿主启动。

Harness 可使用同名浏览器操作，MCP 提供 `browser_launch_server`、`browser_server_status`、`browser_server_close`、`browser_bind` 和 `browser_unbind`。脚本和工具共享已有页面时，必须在宿主预设顶层设置 `"allowBrowserBinding": true`。只在允许其他客户端访问这份资料的预设中开启。脚本和工具不能指定固定端口或路径。

当前通道支持页面、定位器、输入、求值、句柄、绑定、截图、Cookie 和 API 请求等操作。可从导航结果或网络事件读取重定向链、请求和响应正文，也可以监听 WebSocket 帧。每条连接最多保留最近 512 个已发布的请求对象，正文仍受浏览器自身缓存限制。协议方法已按对照版本核对名称，各浏览器的选项、事件顺序和错误信息仍可能有差异。远端上传使用内存数据，不能指定宿主路径。

官方客户端发起页面和元素截图断言时，基准文件由客户端读取。服务端在所属页面中重复解析定位器与遮罩，并返回实际图和可用的差异图。单幅断言图片上限 12 MiB。同一渲染进程内的父子框架可将元素作为求值参数传递，普通 JavaScript 对象仍属于创建它的执行环境。

通过 `page.route()` 或 `context.route()` 拦截 HTTP 请求。处理函数可以调用 `route.continue()`、`route.fallback()`、`route.abort()`，也可以先 `route.fetch()` 再用 `route.fulfill({response})` 返回上游响应。对同一页面，多条连接的规则分别管理。页面规则优先，回退时同一连接的上下文处理函数只执行一次。解除路由或断开连接只撤销本连接的规则。

用 `page.routeWebSocket()` 或 `context.routeWebSocket()` 模拟网页接下来建立的连接，或用 `connectToServer()` 在真实连接的两个方向处理消息。页面规则优先。共享页面时请为不同客户端分配互不重叠的 URL 范围。客户端函数条件无法通过协议完整传输，可能接收全部连接。断开客户端会撤销它的规则和已接管的连接。页面切换文档后旧句柄失效。

### 独立 CDP 会话

用 `context.newCDPSession(page)` 订阅原生 Chromium 事件。参数也可为主框架或单独运行在其他进程的 iframe。与父框架共用进程的 iframe 没有独立会话。使用 `browser.newBrowserCDPSession()` 获取版本或订阅当前连接可见的目标。扩展、Firefox 和 WebKit 不提供这个接口。

```js
const client = await page.context().newCDPSession(page)
try {
  const requests = []
  client.on("Network.requestWillBeSent", e => requests.push(e.request.url))
  await client.send("Network.enable")
  await page.goto("https://example.org")
  return requests
} finally {
  await client.detach()
}
```

这两个入口也可通过 Playwright 协议双向使用。CyberHand 服务端按连接过滤目标列表和发现事件，撤销或复用上下文会使旧调试会话失效。作为客户端时，CyberHand 通过已授权的页面核对 Chromium 上下文 ID。远端空上下文首次打开页面后才会出现在 CDP 发现结果中。页面会话可用 `Target.getTargetInfo` 查询自身，不能指定其他目标 ID。

`client.on("event", fn)` 收到含 `method` 和 `params` 的完整通知，`close` 事件携带原会话。可用 `waitForEvent(name, {predicate, timeout, signal})` 等待指定通知。`send(method, params, {timeout, signal})` 接受毫秒超时和 `AbortController` 的信号。取消只停止等待，已送达的浏览器操作仍可能生效。关闭页面、断开会话或结束脚本都会释放相应的调试资源。

脚本的页面会话可使用 Runtime、Debugger、Network、Fetch 等页面级命令。浏览器会话可查询版本和可见目标。宿主文件、任意目标附加和浏览器全局控制命令受限。每个浏览器最多 32 个独立会话，每个队列最多 512 条或 2 MiB，溢出会通知订阅者。可信的 Rust 宿主可直接调用 `Page::new_cdp_session` 或 `Browser::new_browser_cdp_session`，使用 `CdpSession::send`、`next_event` 和 `detach`。原生接口有完整协议权限，请勿将不可信参数直接传入。

## 截图和打印

`page.screenshot()` 和 `locator.screenshot()` 返回 `Uint8Array`。提供 `path` 时还会在授权目录新建文件，已有文件不会被覆盖。脚本按文件扩展名选择 PNG、JPEG 或 WebP，也可以显式指定 `type`。PNG 不接受 `quality`。WebP 默认无损。

```js
const card = page.getByRole("article").first()
const bytes = await card.screenshot({
  path: "card.png", scale: "css", animations: "disabled",
  mask: [card.locator(".account")], maskColor: "#222",
  style: ".spinner { visibility: hidden }"
})
```

脚本默认保留设备像素，CLI 默认按 CSS 像素输出。视口截图的 `clip` 从当前可见区域左上角起算，`fullPage: true` 时从文档原点起算。定位器会等待元素可见、位置稳定后截取其区域。遮罩覆盖同一标签里各定位器的匹配框，默认洋红色。它依赖截图时的布局，不能用来保证敏感内容完全消失。

默认隐藏输入光标，使用 `caret: "initial"` 保留原状。`animations: "disabled"` 让有限动画走到结尾，截取后再启动无限动画。临时 CSS 也用于框架和开放的 Shadow DOM。`stylePath` 接受一个或多个授权目录内的文件名。`omitBackground` 可在 Chromium 和 WebKit 保留透明背景。Firefox 的协议没有此选项。

Chromium 的 `page.pdf({format: "A4", printBackground: true, path: "page.pdf"})` 也返回字节。自定义纸张宽高和页边距接受 CSS 像素数或带 `px`、`in`、`cm`、`mm` 的字符串。指定 `format` 时按纸型决定尺寸。用 `tagged` 和 `outline` 启用标签和文档大纲。

CLI 使用 `ch browser screenshot --mask='[".account"]' --animations=disabled --filename=page.png` 和 `ch browser pdf --format=A4 --filename=page.pdf`。MCP 对应 `browser_take_screenshot` 和 `browser_pdf_save`。Rust 嵌入使用 `Page::screenshot(ScreenshotOptions)` 取得编码字节，由宿主决定是否写文件。

## ARIA 快照

`page.ariaSnapshot()` 返回 YAML 文本，`page.ariaSnapshotJSON()` 返回嵌套数组。定位器也有这两个方法。默认保留角色、名称、状态、文本和链接。可用 `depth` 限制层级，`boxes: true` 添加相对顶层视口的 CSS 像素坐标。`mode: "ai"` 还包括子框架、元素引用和可点击光标提示。AI 模式会在解析结果不变时缩短链接。请按链接所在文档的 `document.baseURI` 解析，子框架的基准地址见 `/baseURI`。快照中的 `data:` 链接只保留类型前缀，省略正文。屏幕上可见但声明 `aria-hidden="true"` 的元素会标上 `[aria-hidden]`，JSON 对应 `ariaHidden: true`。普通行内文字会合并到所属控件。没有可见区域或禁止指针事件的节点不分配操作引用。

```js
const list = page.getByRole("list")
const yaml = await list.ariaSnapshot()
await expect(list).toMatchAriaSnapshot(yaml)
await expect(page).toMatchAriaSnapshot(`
  - list "订单":
    - /children: equal
    - listitem: 已发货
    - listitem: /待处理/
`)
```

模板按顺序匹配，允许中间有其他节点。用 `/children: equal` 精确匹配当前层，`deep-equal` 也检查后代，`contain` 恢复部分匹配。省略名称时可匹配任意名称，写 `""` 只匹配空名。

用 `getByAriaSnapshot` 把模板变成可反复求值的定位器。例如，页面上有多个「保存」按钮，可以按所在区域的标题区分。选择单个角色时返回该元素，多项模板匹配容纳它们的节点。使用默认快照，不带临时引用或坐标。

```js
const card = page.getByAriaSnapshot(`
  - article:
    - heading "收货地址"
    - button "保存"
`)
await card.getByRole("button", {name: "保存"}).click()
```

页面、框架、定位器和已启用的控制台助手都支持该方法。也可用 Playwright 的结构化选择器，例如 `ch browser click 'aria-template={"kind":"role","role":"button","name":"提交"}'`。Rust 用 `Locator::aria_template` 传入同一 JSON 对象。

引用可交给 `page.getByRef(ref)` 或 CLI 的目标参数。引用只在所属标签和文档中使用，元素移除后需要重新获取。CLI 使用 `ch browser aria-snapshot` 或 `ch browser aria-snapshot-json --mode=ai --boxes`。MCP 的 `browser_snapshot` 可以指定 `format` 为 `yaml` 或 `json`。原生 `snapshot` 的增量游标独立保留。

## 文件快照断言

用 `--browser-root` 指定基准所在目录。Harness 使用当前工作区的文件权限。只比较字符串或二进制时，普通 `run` 不需要打开浏览器。

```js
expect("ready").toMatchSnapshot(["messages", "ready.txt"])
const cart = page.getByRole("article").first()
await expect(cart).toMatchAriaSnapshot({name: "cart.aria.yml"})
await expect(cart).toHaveScreenshot("cart.png", {
  mask: [cart.locator("time")], maxDiffPixels: 10, maxDiffPixelRatio: 0.001
})
expect(await cart.screenshot()).toMatchSnapshot("device.png")
```

名称是相对路径，也可传入路径分段数组。省略名称时会按本次脚本的调用顺序生成 `snapshot-1.png` 等名称。并行脚本或工作流可用 `expect.configure({snapshotDir: "desktop"})` 选择不同子目录。

首次匹配缺失的基准会创建文件并报告失败。核对内容后重跑。只检查已有基准时用 `expect.configure({updateSnapshots: "none"})`。否定断言不会创建基准。普通 `run` 在基准旁另存实际内容和可用的差异图。`ch test` 把诊断文件放在本次尝试的输出目录，关联到断言和用例附件。基准和失败产物可能包含页面中的个人信息。

`toHaveScreenshot` 默认隐藏光标、禁用动画并按 CSS 像素截图，可用 `stylePath` 提供截图样式。支持 PNG 和无损 WebP。首帧匹配已有基准时立即通过。缺少基准或首帧不匹配时，等待两次连续截图稳定后再判断。超时仍在变化时保留实际图、可用的前一帧和差异图，不会把不稳定的画面保存为基准。否定断言在首次观察到差异时通过。

连接 Playwright 服务端时，新基准可由服务端连续截图，直到画面稳定。已有基准文件始终留在本机比较。只想比较内存中的图片时，使用 `page.expectScreenshot()` 或 `locator.expectScreenshot()`。不传 `expected` 会返回稳定截图。显式传入 `expected` 会把该图片发给当前浏览器端点，不能传文件名。

```js
const button = page.getByRole("button", {name: "提交"})
const before = await button.expectScreenshot({timeout: 3000})
if (!before.passed) throw Error(before.message)
await button.hover()
const after = await button.expectScreenshot({expected: before.actual, isNot: true})
if (!after.passed) throw Error(after.message)
```

回执中的 `actual`、`previous`、`diff` 是可选的 `Uint8Array`，可配合 `timedOut`、`message`、`log` 排查失败。Rust 的 `Page::expect_screenshot` 和 `PlaywrightPage::expect_screenshot` 都接收 `ScreenshotExpectation` 和可选的基准字节。

`toMatchSnapshot` 同步比较字符串或字节，不重新截图。两种图像断言默认用 `pixelmatch`，颜色阈值 `threshold` 默认为 0.2，范围为 0 到 1。可指定 `_comparator: "ssim-cie94"`，按感知色差和局部结构比较，此模式使用固定的感知阈值。尺寸不同始终失败。默认不允许有差异像素，同时设置数量和比例时必须两项都满足。

Rust 调用 `PixelTolerance::compare` 比较两份编码图像，或调用 `compare_with(ScreenshotComparator::SsimCie94, expected, actual, true)` 在失败时生成差异图。图片和合并画布均不得超过 3200 万像素。

## 运行测试

在项目根目录运行 `ch test`。下面的用例可以保存为 `form.spec.ts`。它只用到本地页面和内置断言。

```ts
import { test, expect } from '@playwright/test'

test('填写姓名', { tag: '@form' }, async ({ page }, info) => {
  await page.setContent('<label>姓名<input></label>')
  const field = page.getByLabel('姓名')
  await test.step('输入', async () => {
    await field.fill('小林')
    await expect(field).toHaveValue('小林')
  })
  await page.screenshot({ path: info.outputPath('form.png') })
})
```

```sh
ch test --list
ch test form.spec.ts --grep @form --workers 2 --retries 1
ch test --browser all --trace retain-on-failure --reporter html,junit
ch test --last-failed
ch test --only-changed --list
ch test --only-changed=main
```

运行 `ch test --ui` 打开交互界面。先收集用例，不执行测试。可按项目、文件、标题和标签筛选，勾选后用 **Run selected** 运行当前可见的选项，也可以选中一行用 **Run test** 单独执行。选择范围受命令行筛选和分片限制，所需的准备和清理项目会自动加入。**Stop** 中断本轮执行并保留全局清理，不更新上次失败列表。

**Watch** 监视勾选项的用例文件和已导入的本地模块。文件变化后自动重跑受影响的选择。再次点击停止监视。新增、移除或重命名用例后用 **Refresh** 重新收集。界面可检查源码、步骤、重试、输出和附件。默认记录浏览器追踪，点击 **Open trace** 打开对应时间线。配置中的 `use.trace` 或命令行 `--trace off` 可以覆盖默认值。

界面使用独立的临时 Chromium 窗口，`--ui-executable PATH` 只选择这个窗口的程序。使用 `--ui-no-open` 可打印含私有地址的 JSON，在本机浏览器中手动打开。用 `--ui-host localhost` 和 `--ui-port 0` 选择回环地址和可用端口，用 `--ui-timeout 600000` 限制服务时长为十分钟。地址持有者可以读取用例源码、下载附件并触发执行，请勿分享。网页只能选择已收集的用例，环境变量和启动服务的权限仍由命令行授予。

调试时运行 `ch test form.spec.ts --debug` 或 `--debug inspector`。测试只用一个执行器，默认显示浏览器窗口，在每条用例的第一次页面操作前暂停。检查器可查看当前页面、接管后释放、单步和继续。调试期间禁用用例和步骤计时，首个意外失败后停止，`--global-timeout` 仍然生效。普通有窗口的测试也可用 `await page.pause()` 打开检查器，普通无头测试会略过这句。

用 `ch test form.spec.ts --debug cli --controller review` 可以只启动调试通道。标准错误会打印本次用例的 `tw-` 会话名。在第二个终端使用相同控制者和打印出的完整名称。下面用 `$session` 代表这个名称。

```sh
ch browser --controller review attach "$session"
ch browser --controller review -s "$session" debug-status
ch browser --controller review -s "$session" step-over
ch browser --controller review -s "$session" snapshot
ch browser --controller review -s "$session" resume
```

`attach` 返回测试浏览器的当前信息。后续命令直接使用同一短期名称，可用 `--tab` 指定暂停的标签，用 `--pause-id` 和 `--browser-id` 核对目标。调试通道随用例结束撤销，无法用它发布、关闭或替换工作进程的浏览器。中途关闭暂停的标签会使该次操作报告错误。

用 `ch test --list --reporter=json` 导出本次筛选后的清单，不启动测试。清单中的用例没有执行记录，报告按跳过计数，忽略 `onlyFailures`。终端报告写到标准错误，标准输出保留 JSON 回执。`list` 支持 `printSteps` 和 `printFailuresInline`，`failures` 列出失败尝试及后续恢复，`dot` 用 `×` 标出后续有重试的失败尝试，用 `±` 标出重试通过。`list`、`line`、`failures`、`dot` 和 `github` 可用 `omitTags` 省略额外标签。GitHub 批注优先使用错误的源码位置。

报告器可在配置中使用 `reporter: [["html", {outputFolder: "site", title: "Checkout"}], ["json", {outputFile: "data/run.json"}], ["junit", {outputFile: "data/run.xml", includeProjectInTestName: true}]]`。输出路径相对于配置根目录，目标文件须为新文件。JSON 同时提供 `tests`、按项目和用例组织的 `suites` 以及 `stats`。`suites` 中的失败尝试有源码映射时会给出 `errorLocation`，分片运行的 `shardIndex` 从 1 开始，合并 blob 报告时保留。选择 `github` 时向标准错误写入带文件和行号的工作流批注。

JSON、HTML、JUnit 的 `onlyFailures: true` 仅保留失败、重试后通过或有中断记录的用例。每份报告独立统计，不改变退出状态或其他报告。可用 `PLAYWRIGHT_JSON_ONLY_FAILURES`、`PLAYWRIGHT_HTML_ONLY_FAILURES`、`PLAYWRIGHT_JUNIT_ONLY_FAILURES` 覆盖。报告器的 `PLAYWRIGHT_<格式>_OUTPUT_DIR` 以及 JSON、JUnit、blob 的 `_OUTPUT_FILE`、`_OUTPUT_NAME` 遵守同一工作区限制。环境中的目录和文件路径从启动目录解析。

JUnit 用 `includeRetries: true` 分开记录各次执行的耗时、输出和相对报告目录的附件路径，`onlyFailures` 会自动开启它。报告用 `flakyFailure`、`flakyError` 表示最终通过前的失败，用 `rerunFailure`、`rerunError` 表示最终失败时的后续尝试。用例注解写入 `properties`。可用 `addFileAttribute` 和 `fileRoot` 加入相对文件名，用 `stripANSIControlSequences` 清理日志颜色，用 `omitTags` 省略失败详情里的附加标签。

HTML 报告可以按项目或文件分组、按耗时排序，并逐次查看步骤、错误、输出、截图和附件。搜索支持 `s:failed`、`p:chromium`、`@标签`、`annot:注解`、引号和 `!` 排除。用 `mergeFiles: true` 默认合并文件列表，用 `noSnippets`、`noCopyPrompt` 隐藏源码片段和复制提示按钮。附件按内容保存在报告的 `data/` 下，单件不超过 128 MiB，累计不超过 1 GiB。`attachmentsBaseURL` 只修改链接前缀，使用带结尾斜杠的相对路径或 HTTP(S) 地址。设置 `doNotInlineAssets: true` 会把脚本和样式单独放入 `assets/`，拷贝时保留这些目录。可用对应的 `PLAYWRIGHT_HTML_*` 环境变量覆盖设置，例如 `PLAYWRIGHT_HTML_DO_NOT_INLINE_ASSETS=1`。

默认只生成文件。交互终端中显式配置 `open: "always"` 或 `open: "on-failure"` 可在结束时启动报告窗口，`host` 只接受回环地址，`port: 0` 选择空闲端口。CI、MCP、测试服务器和测试面板不会自动弹窗。

图片断言失败时，在 HTML 报告、测试界面或追踪查看器的附件中打开 `Image comparison`。用 `Expected`、`Actual`、`Diff` 切换基准、实拍和差异图。`Slider` 可以拖动分界线，`Blink` 交替展示两帧，再按一次暂停。截图未稳定时用 `Previous` 对比上一帧。原图仍可单独下载。

启用 `use.trace` 时，主追踪 ZIP 包含测试步骤、标准输出、标准错误、断言诊断图和用 `testInfo.attach()` 或 `step.attach()` 保存的附件。没有创建浏览器的测试也能留下测试追踪。多个上下文各自录制，测试信息只写入主追踪。设为 `{mode: "retain-on-failure", attachments: false}` 可以只保留意外失败的追踪，并排除测试附件。此设置不影响浏览器自身的截图和快照。

运行 `ch show-report` 打开当前工作区和控制者最近生成的 HTML 报告。也可以提供 HTML 文件、目录或根目录包含 `index.html` 的 ZIP。默认使用独立的临时浏览器和回环端口 9323。可用 `--browser firefox`、`--executable PATH`、`--host localhost` 和 `--port 0` 选择浏览器及本地端口。指定 `--no-open` 时仅打印含私有地址的 JSON，关闭服务用 Ctrl+C。通过此查看器可以直接打开 CyberHand 报告中的 trace 附件，离线打开 HTML 时可下载追踪 ZIP 交给 `ch show-trace`。HTML 报告可包含脚本，只打开可信来源的报告。

在 Git 工作区内，`--only-changed` 选择相对 `HEAD` 有变化的用例文件，以及直接或间接导入变动模块的用例文件。比较包括已暂存、未暂存和未被忽略的新文件。也可以指定本地提交、分支或标签。命令只读取本地仓库，无需另装 Git。没有受影响的用例时返回成功。通过筛选的项目仍会运行需要的准备和清理项目，除非指定 `--no-deps`。

在可信项目中，配置 `captureGitInfo: {commit: true, diff: true}` 并运行 `ch test --allow-git-info`。同一开关也适用于 `run-test-mcp-server`。没有该授权时不会自动采集。开启后，钩子、用例、JSON 和 blob 报告可读取 `config.metadata.gitCommit` 和 `gitDiff`。其中可能包含姓名、邮箱、提交正文和未提交的源码，分享前请检查。合并分片沿用原报告的元数据。

本机优先记录配置目录内已跟踪文件的未暂存改动。没有此类改动时，与 HEAD 的第一个父提交比较。补丁最多 100000 字节，必要时按解释器参数的剩余空间缩短。在 GitHub Actions、GitLab CI 或 Jenkins 中，用 `--test-env NAME` 逐项提供所需变量。启用采集并识别到 CI 后，默认记录提交和 `metadata.ci`，可用 `commit: false` 或 `diff: false` 分别关闭提交或差异。CI 只比较本地可用的合并请求基准和 HEAD，不联网补取提交。GitHub 事件文件须位于配置目录内。

用 `--reporter=perfetto` 生成 Perfetto 可读取的 `perfetto.json`，查看 Worker 并行时间线、重试、嵌套步骤和全局错误。支持合并分片，同一时间段复用相同并行编号的用例会分配到不同轨道。

对[使用 Istanbul 插桩的应用](#应用插桩覆盖率)，在配置中指定 `use: {trace: {mode: "on", coverage: true}}` 和 `reporter: [["coverage", {outputDir: "coverage"}]]`。运行器会跟踪测试中通过 `browser` 夹具创建的额外上下文，包括用例主动关闭的上下文。使用 `retain-on-failure` 时，只统计保留的追踪。也可以执行 `ch merge-reports --reporter=coverage blob-report` 汇总多个分片。

默认在 `coverage/` 下生成 `coverage-final.json`、`lcov.info` 和 `index.html`。CLI 的 `coverage` 字段包含报告路径以及语句、分支、函数和行的命中统计。没有采集到数据时给出提示，不生成空报告。报告器不会读取页面声明的源码路径，HTML 按文件列出未命中的行号。

自定义报告器可写成项目内的 JS 或 TS 模块，默认导出一个类。在配置里使用 `reporter: [["./summary.ts", {outputFile: "run.txt"}]]`，也可在命令行指定 `--add-reporter=./summary.ts`。

```ts
export default class Summary {
  onBegin(config, suite) {
    console.log("收集用例", suite.allTests().length)
  }

  onTestEnd(test, result) {
    console.log(test.titlePath().join(" / "), test.outcome(), result.duration)
  }

  async onEnd(result) {
    console.log("总耗时", result.duration)
  }
}
```

每个报告器有独立的解释器。构造函数收到配置参数。用例开始和结束、步骤、标准输出、标准错误及全局错误分别送到对应的 `onTestBegin`、`onTestEnd`、`onStepBegin`、`onStepEnd`、`onStdOut`、`onStdErr` 和 `onError`。可以在 `onEnd` 返回 `{status: "failed"}` 改变退出状态，在 `onExit` 做最后的汇总。报告器的 `console` 文本由宿主写入配置的 `outputFile`，未指定时发往标准错误。每个报告器最多输出 8 MiB，无权启动浏览器、访问 Node 模块或自行读写文件。

报告中的 `step.category` 区分 `test.step`、`hook`、`fixture`、`expect`、`pw:api` 和 `test.attach`。断言失败时步骤会带上错误，即使使用了软断言或调用方捕获了异常。页面操作、上下文操作和 API 请求记录在 `pw:api` 中。定位器或导航地址可见于 `subtitle` 和 `params`，最长 256 个字符。自动生成的参数不包含输入值、请求正文、求值脚本、网址凭据、查询串或片段。定位器、网址路径和手动传入的参数仍可能含有敏感内容。用 `testInfo.attach` 会产生独立的附件步骤，用 `step.attach` 会把附件直接放到当前步骤。

`test.step` 的第三个参数可传 `subtitle`、可序列化的 `params`、`location`、`timeout` 和 `box`。例如 `await test.step("加入购物车", add, {subtitle: "SKU 42", params: {sku: 42}, box: true})`。`box` 让错误指向调用步骤的位置。用 `Promise.all` 并发运行的各步独立计时，开始和结束按步骤 ID 配对。异步回调内直接嵌套的 `test.step` 会按源码位置归入父步骤。通过其他模块的异步函数间接启动子步骤时，报告可能无法还原父级。报告器通过 `step.params` 和 `step.subtitle` 查看步骤开始时的数据。失败的 `step.error` 和 `result.error` 有匹配的项目源码时包含 `location` 和带行号的 `snippet`。报告会保留这些内容，请避免在参数和源码中写入凭据。如果自定义报告器均以 `printsToStdio()` 返回 `false`，且没有其他终端报告器，默认在标准错误显示进度。可用 `--quiet` 关闭。

`preprocess({config, suite, testRun})` 在用例筛选后、分片前执行。可通过 `testRun.mode(suite)` 查询执行模式，用 `exclude`、`skip`、`fixme`、`fail` 调整用例或套件。自定义分片时调用 `testRun.skipSharding()`。准备和清理项目仅供查看。离线合并会回放用例和步骤，跳过预处理。

在不同机器或进程运行分片时，使用 `blob` 报告器。每个 ZIP 包含用例、重试、步骤和附件。把各片的 ZIP 放在同一目录，合并时无需浏览器或原始测试源码。

```sh
ch test --shard=1/2 --reporter=blob
ch test --shard=2/2 --reporter=blob
ch merge-reports --reporter=html,json,junit blob-report
```

可用 `["blob", {outputDir: "bundles"}]` 或 `outputFile` 指定位置。合并命令识别 Playwright 的 `report.jsonl` 和归档资源，用 `-c` 显式指定输出配置。合并时会给附件分配新文件名，不读取报告中的本机路径。重试失败、超时和全局钩子错误都会反映在汇总状态中。

全局 `tag` 接受 `"@ci"` 或 `["@ci", "@windows"]`，标签必须以 `@` 开头。运行器依次收集全局、套件、用例的标签，同一层先取标题里的标签，再取显式 `tag`。标签保留顺序和重复项，可用于 `--grep`。`testInfo.tags` 包含全部标签，`testInfo.config.tags` 只含全局标签。

`defineConfig(base, overrides)` 合并顶层 `use`、`expect`、`build` 和同名项目的 `use`，并依次加入各组 `webServer`。`config.filteredProjects` 包含直接选中的项目，隐式运行的依赖和清理项目仍在 `config.projects`。钩子、用例和报告器中的 `config.argv` 包含直接调用 `ch test` 的命令行，包括 `--` 后的参数。服务端代为执行的测试使用空数组。请勿在命令行传入密钥。

自动收集用例时，默认读取各级 `.gitignore`。显式设置 `testDir` 后默认不应用忽略规则。可在全局配置或各项目中设置 `respectGitIgnore` 切换。

默认收集 `*.spec.js`、`*.test.ts` 等 JS、TS 文件，也识别 `.mjs`、`.cjs`、`.mts`、`.cts`、`.jsx` 和 `.tsx`。可用 `文件名:行号`、`--grep-invert`、`--test-list` 和 `--project` 筛选。用 `--fully-parallel` 拆开独立用例，`--repeat-each 2` 重复运行，`--shard 1/3` 选择第一片。显式串行组保持顺序，失败时在新 Worker 中从组首重试。普通用例失败时只重试该用例。每个 Worker 拥有独立解释器和浏览器控制者。设置了项目级并发上限时，`testInfo.project.workers` 返回换算后的整数。全局并发上限仍生效。用 `test.skip("等待环境就绪")` 可以直接记录跳过原因，`test.fixme`、`test.fail` 和 `test.slow` 也支持单独传入说明。

可用 `-c` 指定目录或配置文件。自动查找时优先使用 `cyberhand.config.*`，其次使用 `playwright.config.*`，支持 JS、TS、JSON 和 JSONC。为不同引擎配置[命名预设](#复用设置和初始登录态)后，可以使用下面的配置。

```ts
import { defineConfig } from 'cyberhand/test'

export default defineConfig({
  testDir: './tests',
  workers: 2,
  use: { screenshot: 'only-on-failure', trace: 'on-first-retry' },
  retries: 1,
  projects: [
    { name: 'desktop', use: { browserName: 'chromium', preset: 'desktop' } },
    { name: 'gecko', use: { browserName: 'firefox', preset: 'gecko' } }
  ]
})
```

首个参数解构声明所需的夹具。收集用例时会检查未定义的依赖、循环依赖和 Worker 对测试级夹具的依赖，`--list` 不执行夹具。多个 `test.extend()` 分支用 `mergeTests()` 合并时，公共基类只注册一次。只用 `request` 的测试无需安装浏览器。浏览器由 Worker 共享，`context`、`page` 和独立的 `request` 随用例释放。用 `test.extend()` 定义夹具，`await use(value)` 前面准备资源，后面释放资源。依赖按逆序释放。`beforeAll` 和 `afterAll` 共享 Worker 夹具。每个钩子单独创建并释放用到的测试级夹具，内置 `page` 和 `context` 只能在用例或逐例钩子中使用。需要跨用例保留页面时，用 `browser.newContext()` 手动创建上下文。在夹具选项中设 `auto: "all-hooks-included"` 可让它也在每个套件钩子里自动运行。只依赖 Worker 夹具的条件修饰函数在套件内执行一次，依赖测试夹具的条件逐例运行。项目可以用 `dependencies` 指定前置项目，用 `teardown` 指定清理项目。

自定义夹具可写为 `[async ({}, use) => { await use(value) }, {title: "准备订单", timeout: 10000}]`。准备和清理合用这 10 秒，用例使用夹具的时间单独计算。Worker 夹具默认使用项目时限。单独为每个 `beforeAll` 和 `afterAll` 计时，`afterEach` 与普通夹具清理共享新的清理时限。报告显示钩子名、夹具名和准备或清理阶段。设置 `box: true` 在 HTML 报告里折叠夹具，`box: "self"` 只显示里面的步骤。

用 `mount` 测试组件时，把 `use.baseURL` 指向自己的组件展示页。该页面提供 `window.mount({story, props})`，把组件渲染到 `#root` 下，也可提供 `window.unmount()`。每次调用夹具都会重新导航到展示页。返回的定位器支持 `update(props)`，它在原页面再次渲染同一组件，状态能否保留取决于展示页。传入的回调会在测试解释器内执行，只使用可信的展示页。

```ts
test('更新标题', async ({ mount }) => {
  const panel = await mount('Panel/Default', { title: '收件箱' })
  await expect(panel.getByRole('heading')).toHaveText('收件箱')
  await panel.update({ title: '已归档' })
  await expect(panel.getByRole('heading')).toHaveText('已归档')
  await panel.unmount()
})
```

`retries` 可以是次数，也可以按错误消息设置上限。例如 `retries: [{count: 0}, {count: 2, condition: /temporary/i}]` 只重试出现 temporary 的失败。每轮使用最近一次失败中匹配的最大值，不累加。配置、项目和 `test.describe.configure()` 都能设置，条件使用 Rust `regex` 支持的表达式语法。

默认 `retryStrategy: "immediate"` 在失败后尽快重试。`"deferred"` 先执行还没运行的用例，重试仍可并发。`"isolated"` 把重试放到最后，一次只执行一个重试任务。串行套件按组重跑，依赖项目会等前置项目的全部重试结束。用例中用 `testInfo.retry` 取得本轮编号，首次执行为 0。

并行用例之间可以用 `test('保存设置', {lock: 'settings'}, fn)` 声明互斥资源。`lock` 也可以是字符串数组。`test.describe` 的 `lock` 和多次 `test.describe.configure({lock: ...})` 会累加，`testInfo.locks` 给出当前用例声明和继承的锁名。`-exclusive-` 要求独占本次运行。锁在同一次测试运行的项目间共享，不能协调独立进程或不同分片。

默认和串行模式下，同一组用例从开始到结束一起持有需要的全部锁。等待锁不占用 Worker 和单个用例的超时预算，仍计入全局超时。

设置 `use.connectOptions` 会让 `browser`、`context`、`page` 夹具使用已有的 Playwright 服务端。先在宿主的浏览器预设中配置 `wsEndpoint` 和需要的 `wsHeaders`，在测试配置里用 `use: {preset: "peer", connectOptions: {timeout: 10000}}` 引用它。也可在 `connectOptions` 传入相同的 `wsEndpoint`。测试文件不能自行授予连接权限或覆盖握手头。地址不匹配或连接失败时用例会报错。

`use.contextOptions` 可传入 `recordHar` 等上下文设置。直接设置的 `use.viewport`、`use.locale` 等同名选项优先。测试中手动调用 `browser.newContext()`、`browser.newPage()` 和 `playwright.request.newContext()` 也会继承当前用例中适用的设置。单次调用的显式参数优先。

使用 `use.reuseContext: true` 可让同一 Worker 的用例通过复用接口申请上下文。兼容的配置可从空白页开始，旧句柄失效。CyberHand 本机为每次申请分配新的存储分区，只有支持按连接隔离的服务端才会复用底层上下文。开启录像时，每个用例使用独立上下文。

在配置中用 `webServer` 管理本地服务。顶层服务在全局准备之前启动，项目服务在准备之后启动、在清理回调之前停止。项目选择包含依赖和清理项目。可以传一个对象或数组。单个对象只指定 `port` 时，默认 `baseURL` 为 `http://localhost:<port>`，显式的 `use.baseURL` 优先。

```ts
export default {
  webServer: {
    command: "npm run dev",
    url: "http://127.0.0.1:3000/health",
    reuseExistingServer: true,
    timeout: 30000
  },
  use: {baseURL: "http://127.0.0.1:3000"}
}
```

`ch test` 可以复用已有服务，结束时保留该服务。只有在信任项目配置和服务命令时才使用 `ch test --allow-web-server`。它授权 Rust 宿主用系统命令解释器启动配置中的命令，命令会继承宿主环境。应用自己的开发工具须已安装。`--list` 和 `merge-reports` 不启动服务。

可以用 `url` 等待 HTTP 响应，或用 `port` 等待本机 TCP 连接。还可设置 `wait: {stdout: /Ready on (?<port>\\d+)!/}` 或 `wait.stderr`，满足任一就绪条件即继续。命名捕获以大写键名进入本次测试的 `process.env`。用 `cwd` 指定项目内的工作目录，`env` 设置命令环境，`stdout` 和 `stderr` 各接受 `pipe` 或 `ignore`。默认等候 60 秒。Unix 可用 `gracefulShutdown: {signal: "SIGTERM", timeout: 5000}` 先通知进程组，Windows 用 Job Object 管理进程树。

测试解释器中的 `process.env` 与系统环境相互独立。需要读取指定变量时使用 `ch test --test-env CI`，可以重复指定。全局准备写入的字符串供后续脚本读取，不会修改宿主环境或服务命令。

整次运行只需执行一次的操作可以放在 `globalSetup` 和 `globalTeardown`。两者都接受项目内的文件名或有序数组。每个文件默认导出一个接收完整配置的函数。准备函数还可以返回清理函数，保留请求上下文等局部变量。收尾时先逆序执行这些回调，再按配置顺序执行独立清理文件。`--list` 不调用钩子。准备失败会跳过用例，已注册的清理仍会执行。钩子错误见回执的 `errors`。

```ts
// 在配置里指定 globalSetup: './setup.ts'
import { request } from 'playwright'

export default async function setup(config) {
  const api = await request.newContext({ baseURL: config.projects[0].use.baseURL })
  await api.post('/test/start')
  return async () => {
    await api.post('/test/finish')
    await api.dispose()
  }
}
```

配置目录也是文件操作的授权范围，请只运行可信的项目。脚本可访问网络并操作浏览器。收集时禁止外部操作。内置编译器将 TypeScript 转为 JavaScript，支持构造器参数属性、枚举和命名空间，运行时不检查类型。解释器识别 `@playwright/test`、`playwright/test`、`playwright` 和 `cyberhand/test` 的内置导入，不提供 Node.js 环境或任意 npm 包。自定义浏览器路径放在宿主预设中。

可以在配置、用例和夹具中用静态 `import`、`export` 复用项目文件。例如在 `fixtures.ts` 中导出 `export const test = base.extend(...)`，在 `tests/form.spec.ts` 中用 `import { test } from '../fixtures'`。支持默认导出、别名、命名空间和重导出，也能从 `./fixtures.js` 解析到 `fixtures.ts`。同一解释器内多次导入只执行一次，重试会重新初始化。路径必须留在配置目录内，不得经过链接、包目录或仓库内部目录。每个入口的模块图最多 128 个文件，源码合计和连接后的程序各限 128 KiB。

用 `import cases from './cases.json' with {type: 'json'}` 导入项目内的 JSON 数据。也支持旧式 `assert {type: 'json'}` 和省略属性。文件只提供默认导出，须为有效 JSON。导入同一文件的模块共享该解释器内的对象。

动态导入 `await import('./helpers')` 在首次调用时执行模块，并发导入共享完成结果。模块名必须是字符串字面量。运行器在收集时解析这些依赖，因此能跟踪改动，缺失或越界的文件也会在收集时报告。

CommonJS 项目可使用 `const {test, expect} = require('@playwright/test')`、`exports.name` 和 `module.exports`。支持 `__filename`、`__dirname`、项目 JSON、同步 ES 模块和循环引用。`require()` 只接受字面量模块名，首次调用时执行模块。要加载自身或静态依赖中含顶层 `await` 的模块，请使用 `await import()`。内置接口不提供 Node.js 的文件、网络和进程模块。

页面对象里常用的 `constructor(private readonly page: Page) {}` 会保存传入的页面。默认和 `target: "ES2022"` 及更新目标一样，实例字段在构造器正文前初始化。此时请在构造器里用 `this.page` 初始化定位器。旧项目可在 `compilerOptions` 里设置 `useDefineForClassFields: false`，或使用较早的 `target`，让参数属性先赋值。`target` 在这里仅影响字段语义。

`.tsx` 和 `.jsx` 也可作为用例或辅助模块。经典 JSX 支持项目内定义的 `jsxFactory` 和 `jsxFragmentFactory`，默认使用 `React.createElement` 和 `React.Fragment`。自动模式 `react-jsx` 和 `react-jsxdev` 所用运行库须能从项目内解析，可通过 `jsxImportSource` 配合路径别名指定。导入的 `.css`、`.less`、`.scss` 文件必须存在，按空模块加载，不会向页面注入样式。

路径别名从每个模块最近的 `tsconfig.json` 或 `jsconfig.json` 读取，到项目根目录为止。支持 `compilerOptions.paths`、`baseUrl`、`allowJs`、项目内的 `extends` 和 `references`。比如 `{"compilerOptions":{"paths":{"@pages/*":["./tests/pages/*"]}}}` 可以让 TypeScript 用例导入 `@pages/cart`。JavaScript 文件需要 `allowJs: true`，`jsconfig.json` 默认开启。测试配置的 `tsconfig` 选项统一指定用例和全局钩子的映射。命令行 `--tsconfig 文件` 优先，还用于加载测试配置本身。

在配置中设置 `build: {external: ['**/compiled/*']}` 可以把已构建的模块按普通 JavaScript 解析。匹配的文件仍由内置解释器加载并跟踪依赖，适用于用例、全局钩子和报告器。这些文件内的相对导入需要准确的文件名及扩展名，不做 TypeScript 路径映射或扩展名替换。配置本身先于此设置加载。

配置 `snapshotPathTemplate` 可以指定文件布局。比如 `{snapshotDir}{/projectName}/{testFilePath}/{arg}{-snapshotSuffix}{ext}` 会按项目和测试文件归档。也可在 `expect.toHaveScreenshot.pathTemplate` 和 `expect.toMatchAriaSnapshot.pathTemplate` 中单独配置。模板支持 `testDir`、`snapshotDir`、`testFileDir`、`testFilePath`、`testFileName`、`testFileBaseName`、`testName`、`platform`、`projectName`、`snapshotSuffix`、`arg` 和 `ext`。占位符中的前置分隔符只随非空值输出。用 `info.snapshotPath('cart.png', { kind: 'screenshot' })` 核对路径，省略文件名可以预览下一个自动编号。

用 `ch test -u` 接受缺少或不匹配的文件快照。等价于 `--update-snapshots=changed`。也可在配置里设置 `updateSnapshots`。命令行优先。

| 模式 | 缺少基准 | 已有基准 |
| --- | --- | --- |
| `default` | 生成并报告失败，等待审核 | 比较 |
| `none` | 报告失败 | 比较 |
| `missing` | 生成并接受 | 比较 |
| `changed` | 生成并接受 | 按匹配器和容差判断，更新不匹配的基准 |
| `all` | 生成并接受 | 按实际内容更新，包括容差内的差异 |

内联 ARIA 断言可以先写成 `await expect(button).toMatchAriaSnapshot('')`。默认生成统一差异补丁，路径在回执的 `sourceUpdates.patch`。在仓库根目录用 `git apply --check <补丁路径>` 核对。需要直接修改源文件时，使用 `ch test -u --update-source-method=overwrite`。选择 `3way` 会在源文件里留下冲突标记供手工选择。配置项为 `updateSourceMethod`。只能更新静态字符串或没有插值的模板字符串。同一位置的多个结果不一致、存在动态参数或源文件在运行期间变化时，请先核对报错。

否定断言和不稳定的截图不会更新基准。新增和替换的文件见每次尝试的 `snapshots`。普通 `run` 和 Harness 脚本无法授予自己替换基准的权限。

标准输出是一条 JSON 回执。每个用例的 `results` 保留历次尝试、步骤、错误、耗时和附件。重试成功标记为 `flaky`，需要严格检查时加 `--fail-on-flaky-tests`。报告及附件默认写入 `test-results` 下独立的运行目录，路径见 `reports` 和 `attachments`。每个项目可指定工作区内的相对 `outputDir`，命令行 `--output` 优先。

`reportSlowTests: {max: 5, threshold: 300000}` 默认列出耗时超过五分钟的前五个测试文件。`threshold` 以毫秒计，`max: 0` 不限数量，`reportSlowTests: null` 关闭统计。回执的 `slowTestFiles` 按项目和文件汇总耗时，跨多个工作进程的文件不参加排名，避免把并行时间相加。

`preserveOutput` 默认是 `"always"`。`"failures-only"` 保留结果与预期不符的每次尝试，重试成功后仍能查看前一次失败的文件。`"never"` 在报告器结束后回收本次新建的临时用例目录。回执中带 `outputDiscarded: true` 的尝试，其临时路径在运行结束后失效。需要归档附件可使用 blob 报告。保留规则不清理过往运行、基线文件或独立报告。

截图、录像、源码和网络追踪可能含敏感信息。文件快照默认在测试文件旁的 `文件名-snapshots` 目录，首次生成基线仍会报告失败，审核后再执行。用例正文或 `beforeEach` 在等待异步操作时超时，运行器会先取消该脚本未完成的操作，再用原夹具执行 `afterEach`、夹具释放和 `afterAll`。清理有独立时限。手动停止、全局超时、同步阻塞、独立计时的夹具超时或清理再次超时时，运行器可以直接中止解释器并关闭浏览器。请勿依赖被中断的 JS 继续执行。报告仍保留已完成的步骤、被中断的步骤及通过 `testInfo.attach()` 或 `step.attach()` 保存的附件。步骤先超时时，错误中会显示步骤名称和时限。

## 脚本断言

`ch run`、`browser run-code` 和 Harness 可以使用 `expect`。普通值同步检查，页面、定位器、请求结果、Promise 和轮询断言需要 `await`。

```js
const quick = expect.configure({timeout: 2000})
await quick(page.getByRole("button", {name: "Save"})).toBeEnabled()
await page.getByRole("button", {name: "Save"}).click()
await expect.poll(() => page.title(), {intervals: [100, 250]}).toContain("Saved")
await expect(Promise.resolve({count: 3})).resolves.toEqual({count: expect.any(Number)})
```

`expect.poll(fn)` 重读结果，默认等待 5 秒。`await expect(fn).toPass({timeout: 5000})` 会重新执行整个回调，默认没有单独的超时。请把提交、付款等有副作用的动作放在回调之外。两种等待都使用宿主时间。回调返回的 Promise 一直未完成时也会受断言超时限制。传入 `signal` 可取消等待，停止工作流会中断它自己的轮询。超时不会撤销回调已产生的副作用。

`expect.soft.poll(...)`、`expect.soft.configure(...)` 和 `expect.soft.extend(...)` 都保留软断言行为。`expect.extend` 添加的新匹配器也能用在原实例上，替换同名内置匹配器只影响返回的新实例。同步自定义匹配器可用于嵌套比较，例如 `expect(result).toEqual({count: check.toBeEven()})`。测试中用 `expect.getState()` 读取当前测试名和源码路径。

`expect.soft(value, "检查名称")` 记录失败并继续执行，结束时仍会报告失败。自定义匹配器可用 `expect.extend()` 添加。匹配器中可以读取 `this.isNot`、`this.promise` 和 `this.timeout`。`this.utils` 提供 `matcherHint`、`stringify`、`printExpected`、`printReceived`、`printWithType`、`diff` 和 `printDiffOrStringify`。格式化会截断过宽或过深的值，诊断使用纯文本。每个工作流有独立的 `w.expect`，可以共用外层的普通变量。

运行用例时，软断言失败会立即出现在 `test.info().errors` 中。`info.error` 保留首个错误。支持 `cause`、抛出的普通值 `value` 和断言目标的 `errorContext`。目标仍可读取时，失败的定位器断言会尽量保留当时的无障碍快照。报告可能含页面文字，分享前请检查。

有错误的测试会尝试附加 `error-context.md`，包含错误详情和已加载模块中的相关源码片段。没有断言快照时，运行器会在清理前尝试读取当前页面的无障碍树。附件遵守 `preserveOutput`，选择 blob 报告时也会一起归档。已有同名文件不会被覆盖，写入失败可查看结果的 `errorContextFailure`。

页面和定位器断言会重新查找元素，直到匹配或超时。单元素断言遇到多个匹配项会报错。元素不存在时，可以用 `toBeHidden()` 或 `not.toBeAttached()`。如果要检查内容，即使用 `not.toHaveText()` 也会等元素出现。字符串文本会合并连续空白，正则表达式匹配原文。

通过 Playwright 通道连接时，常用页面和元素断言在浏览器服务端重试。捕获断言失败时，可从 `error.matcherResult` 读取 `timedOut`、`log` 和可用的 `actual`、`ariaSnapshot`。这些字段可能包含页面内容。传入 URL 谓词、自定义轮询间隔、有重复引用的 JS 属性值或启用本地遮罩处理器时，由脚本逐次检查。可用 `signal` 取消单个远程等待。Rust 中用 `PlaywrightPage::expect`，断言失败返回 `passed == false`，连接错误返回 `Err`。

```js
const buyer = page.getByRole("textbox", {description: /联系人/})
await expect(buyer).toHaveAccessibleErrorMessage("请填写姓名")
await expect(buyer).toBeInViewport({ratio: 0.5})
await expect(page.locator("select[multiple]")).toHaveValues(["red", /blue/])
await expect(page.locator("li")).toContainClass(["selected", "disabled"])
await expect(page).toHaveURL(url => url.pathname === "/orders")
```

`toHaveText([...])` 和 `toHaveClass([...])` 按顺序逐项检查整个列表。`toContainText([...])` 允许跳过中间项，`toContainClass()` 按完整类名检查。`toHaveJSProperty("data.item", value)` 在页面环境读取属性，支持点分路径。

### 滚动与勾选

`await locator.scrollIntoViewIfNeeded()` 会等待目标布局稳定，已完全露出的目标会留在原位。使用 Rust 时可调用 `page.scroll_into_view_if_needed(&locator).await?`。`boundingBox()` 读取布局，所以设置了 `visibility: hidden` 的元素仍可能有矩形。

`check()` 和 `uncheck()` 先读取当前状态。状态已经符合要求时，即使控件隐藏或禁用，也不会点击。要切换单选按钮，请勾选同组的另一个选项。

点击、悬停、轻触、勾选和拖放会自动滚动。用 `await button.click({scroll: "none", trial: true})` 检查当前位置能否点击。它不会滚动或发出点击。命令行可用 `ch browser click TARGET --scroll=none --trial`。需要点按长画布中的某个位置时，传入相对于内边距边缘的 `position: {x, y}`。

在内嵌框架中，指针操作会逐层检查目标是否被遮挡。框架及其祖先的缩放、旋转、倾斜和 CSS 透视变换会影响点击位置、`boundingBox()`、带坐标的 ARIA 快照、元素截图和遮罩。返回的矩形沿主页面坐标轴对齐，旋转或透视投影后可能包含目标外的区域。

MCP 的 `browser_scroll_into_view` 只滚动到目标。`browser_click`、`browser_hover` 和 `browser_drag` 支持 `scroll` 和 `trial`。拖放可以分别指定 `sourcePosition`、`targetPosition` 和移动步数 `steps`。

### 处理意外遮挡

本地页面和 Playwright 通道都支持定位器处理器。连接远端时，脚本保留回调和它捕获的变量，远端只通知哪些重试点可以重新检查遮挡。取消或超时会停止等待，不会重放已经发出的点击。若回调还在运行，同一页面不会再次进入该回调。

在动作和断言重试时，`page.addLocatorHandler()` 可以移除偶尔出现的遮罩。处理器接收原定位器，默认等它隐藏后再继续。触发器位于 iframe 时，移除整个 iframe 也会结束等待。处理器和等待时间都计入原操作的超时。

```js
const close = page.getByRole("button", {name: "稍后提醒"})
await page.addLocatorHandler(close, async button => {
    await button.click()
}, {times: 2})
await page.getByRole("button", {name: "下一步"}).click()
await page.removeLocatorHandler(close)
```

始终可见的触发器应指定 `noWaitAfter: true`。同一页面的处理器依次执行，处理器内的操作不会再次触发处理器。使用 `force: true` 会跳过检查。处理器可以改变焦点和鼠标位置，需使用独立完成的定位器动作，避免把一次输入拆成多步。

## 脚本、事件和文件

默认情况下，CLI 脚本不能为浏览器操作指定本地文件。需要读写文件时，启动脚本的用户可以用 `--browser-root` 授权一个已存在的目录。脚本参数和页面内容都不能扩大授权。这个目录用于上传、视频、追踪、截图、状态和其他浏览器文件操作。相对路径从该目录解析，输出文件不能已存在。只授权本次任务所需的文件。

```sh
ch browser run-code 'async page => (await page.context().storageState({path:"state.json"})).origins.length' --browser-root=./artifacts
ch run --browser-root ./artifacts 'const ctx=await browser.newContext({storageState:"state.json"}); const count=(await ctx.cookies()).length; await ctx.close(); return count'
```

脚本调用 `storageState({path})` 后依然得到状态对象。也可以给 `setStorageState()` 或 `request.newContext({storageState})` 传入相对文件名。Harness 遵循当前工作区的文件权限，MCP 使用服务启动时的 `--browser-root`。

`ch browser run-code` 接收形如 `async page => …` 的函数。`ch run` 接收允许顶层 `await` 和 `return` 的脚本，见[脚本与动态工作流](run.md)。在已打开的浏览器上使用下面的写法可以捕获点击时立即出现的弹窗。

```js
const opened = page.waitForEvent("popup", {timeout: 5000})
await page.getByRole("link", {name: "预览"}).click()
const preview = await opened
await preview.waitForLoadState()
return {title: await preview.title(), tab: preview.id()}
```

### 自动释放资源

在脚本和测试中用 `await using` 声明资源。离开代码块时，即使执行了 `return` 或抛出异常，也会从最后一项开始依次等待释放。浏览器、上下文、页面、对象句柄、独立请求客户端、响应，以及初始化脚本、路由、追踪等操作返回的可释放句柄都支持这种写法。

```js
await using page = await context.newPage()
{
    await using rule = await page.route("**/status", route =>
        route.fulfill({json: {ready: true}}))
    await page.goto(args.url)
}
await page.reload()
```

重载时这条路由已经撤销。也可显式调用 `await rule.dispose()` 提前撤销单次注册，不影响同一地址的其他处理器。解释器用专用属性键实现 `Symbol.dispose` 和 `Symbol.asyncDispose`，不提供任意新建符号的功能。强制停止解释器时不能依赖脚本清理。

### 事件与页面内容

`waitForEvent()` 可接受异步的 `predicate`。等待前一个事件的条件返回时，后续事件仍会进入判断，第一个满足条件并完成判断的事件会结束等待。超时包含条件运行的时间。Worker 和 WebSocket 关闭后，在它们上面等待其他事件的操作会收到关闭错误。

`page.content()` 和 `frame.content()` 读取当前文档的 HTML，保留文档类型。传入 `{includeShadow: true}` 或使用 `ch browser content --include-shadow` 可将开放的 Shadow DOM 写成嵌套的 `<template shadowrootmode="open">`。这需要浏览器支持 `Element.getHTML()`。关闭的根不会被读取，子框架的内容要从对应的 `frame` 读取。Rust 宿主可以用 `Page::content(true)` 获取相同结果。

`page.evaluate(fn, arg)` 在网页中执行函数。把参数作为 `arg` 传入，函数不能捕获解释器的外层变量。网页可以发起网络请求。脚本可以用 `tools.browser({action:"snapshot"})` 等方式调用 Rust 操作，也可用 `browser.session("另一个名称")` 管理另一个浏览器。

通过 `page.on("console", fn)`、`page.waitForEvent("console")` 或 `await page.consoleMessages()` 取得日志。用 `message.text()` 读取文本，`message.args()` 返回脚本可操作的 `JSHandle` 数组。例如，页面输出 `console.log("order", {id: 42})` 后，`await message.args()[1].getProperty("id")` 返回属性句柄，可调用 `jsonValue()` 读取值。页面输出 DOM 元素时，`message.args()[0].asElement()` 可以取得第一个参数对应的元素句柄，调用 `click()` 等操作。实时事件和历史记录分别持有句柄，可以独立释放。对象依赖原执行环境，导航后请重新获取。参数超过日志或句柄容量时只保留文本。

在多次 CLI 调用之间，可先用 `event-cursor` 记录位置，再执行点击，用 `wait-for-event download --after=位置` 或 `events --after=位置` 查询。事件记录有上限，过期时重新观察。`downloads` 返回当前标签的下载条目，`download-save ID 新文件` 导出，`download-cancel ID` 取消，`download-delete ID` 丢弃内部副本。下载建议文件名不决定保存路径。文件导出拒绝覆盖已有文件。

在 Harness 的动态工作流中，使用 `w.browser`、`w.page` 或 `w.tools.browser`。工作流结束后会清理它创建的浏览器。使用外层 `browser` 会操作外层会话。

脚本拿到下载对象后，可用 `await download.path()` 获取当前上下文的临时文件位置。关闭上下文或删除下载后，路径会失效。需要保留时用 `await download.saveAs("report.csv")` 写入已授权工作区。

```js
const stream = await download.createReadStream()
let size = 0
for await (const bytes of stream) size += bytes.length
return size
```

读取器也提供异步的 `read(字节数)`，最大片段 256 KiB，读完返回 `null`。CLI 使用 `download-read ID --offset=0 --length=4096`，MCP 使用 `browser_download_read`。两者都返回 Base64 片段和标明是否到达末尾的 `end`。

### 键盘输入

`page.keyboard.press("Shift+1")` 指定字符 `1`，`page.keyboard.press("Shift+Digit1")` 按美式键盘的物理键，输入 `!`。左右修饰键可以分开按住，`Shift` 与 `ShiftLeft` 对应同一个键。小键盘默认用于导航，例如 `Numpad1` 是 End，`Shift+Numpad1` 才输入数字。

定位点击、悬停或轻触时，省略 `modifiers` 会保留已经按住的键。`await button.click({modifiers: ["ControlOrMeta"]})` 只在操作期间使用指定的修饰键，macOS 用 Command，其他平台用 Control。传 `modifiers: []` 可以临时松开所有修饰键。页面能收到按下和松开事件，`trial: true` 也会切换修饰键。

如果需要逐字触发按键事件，用 `locator.pressSequentially(text)`。键盘布局以外的字符会作为文本插入。只需要插入文字时，用 `page.keyboard.insertText(text)`，不会逐个模拟按键。

### 关闭前确认

`browser.newPage()` 为单个页面创建专用上下文，关闭这个页面会直接关闭上下文。需要处理未保存内容的确认框时，先调用 `browser.newContext()`，再用 `context.newPage()` 打开页面。

对 `context.newPage()` 打开的标签，`page.close()` 直接关闭，`page.close({runBeforeUnload:true})` 请求浏览器执行离开检查。页面需要先有真实交互才能触发确认框。没有对话框监听器时，脚本自动同意离开。若要保留未保存的内容，可以像下面这样拒绝离开。

```js
page.once("dialog", dialog => dialog.dismiss())
await page.close({runBeforeUnload:true})
if (!page.isClosed()) await page.bringToFront()
```

导航和加载等待优先使用本次调用的 `timeout`，然后依次查找页面的导航超时、页面的普通超时、上下文的导航超时和上下文的普通超时。`timeout: 0` 可取消本次操作的时限。停止脚本、取消信号和页面关闭仍然有效。跨框架操作共用一次超时，查找 iframe 也计入其中。

`goto()` 只改变网址片段时也会等到目标框架更新地址，并返回 `null`。本地开发地址如 `127.0.0.1:8000` 可省略 `http://`。页面已通过 `setExtraHTTPHeaders()` 设置 `Referer` 时，单次导航不能指定另一个值。

用定位器执行 `click()` 或 `press()` 时，如果操作触发了当前标签页的顶层导航，默认等到浏览器提交新文档或结束这次导航。此时图片等资源可能还在加载。要等待应用就绪，可继续等待目标元素或 `page.waitForLoadState()`。需要自己管理跳转时可传 `{noWaitAfter: true}`，命令行用 `--no-wait-after`。通过坐标点击或直接使用 `page.keyboard` 不会触发这一等待。

导航请求被取消或连接失败时，`waitForNavigation()` 和 `waitForURL()` 会收到所等框架的错误。子框架的失败不会结束主页面的等待。若脚本连续修改两次历史记录，导航谓词仍能匹配中间的地址。

导航等待中的函数接收 `URL`，例如 `await page.waitForURL(url => url.pathname === "/done")`。等待请求和响应时，函数接收对应的 `Request` 和 `Response`。先开始等待再触发导航，避免错过立即完成的请求。

```js
const reply = page.waitForResponse("/api/**/{cart,checkout}?currency=CNY")
await page.getByRole("button", {name: "结账"}).click()
return (await reply).status()
```

示例使用当前上下文的 `baseURL`。以 `*` 开头的模式跨来源匹配。单个 `*` 不跨越路径分隔符，`/**/` 可匹配零层或多层目录，`?` 代表查询分隔符，花括号内用逗号分隔备选值。URL 等待、框架查找、网络路由和 HAR 过滤共用这套规则。

路由的 `{times: 1}` 只消耗一次匹配机会。函数条件和 `URLPattern` 跳过的请求不会消耗次数。`context.route` 在整个上下文中共享次数，`page.route` 只对当前页计数。

对于带命名参数的路径，可创建 `URLPattern`。它也能用于 `waitForURL`、`waitForNavigation`、`frame`、`waitForRequest`、`waitForResponse`、`routeWebSocket`、`routeFromHAR` 和 `toHaveURL`。只给出 `pathname` 时不限定主机。需要限制来源时，在规则中指定协议和主机，或使用带基准地址的字符串构造函数。

```js
const order = new URLPattern({pathname: "/orders/:id"})
await page.route(order, (route, request) => {
  const {id} = order.exec(request.url()).pathname.groups
  return route.fulfill({json: {id}})
})
await page.goto("/orders/21")
await expect(page).toHaveURL(order)
await page.unroute(order)
```

无需先调用 `browser.info()`。页面操作返回时，`context.pages()` 和 `page.isClosed()` 会反映浏览器已报告的标签变化。弹窗可能在操作返回后才提交首个文档，需要精确等到它打开时请预先注册 `page.waitForEvent("popup")`。

`on` 和 `once` 能收到同一上下文里其他标签触发的事件。脚本只等待监听器返回结果时也会继续收取事件，例如 `await new Promise(resolve => page.once("console", resolve))`。需要超时或取消时可用 `waitForEvent`。脚本或工作流返回后，监听器随它结束。

事件等待可传入 `{signal: controller.signal}`。调用 `controller.abort(reason)` 会结束这一次等待并移除对应的临时监听器，异常名为 `AbortError`，`cause` 保留原始原因。设 `timeout: 0` 可以关闭超时，仍可主动取消。页面、上下文、调试会话、Worker、WebSocket 和 WebMCP 都支持这一用法。用 `prependListener` 将监听器放在同名事件的队首，`prependOnceListener` 只响应本对象的第一次匹配事件。

关闭页面、上下文或浏览器时可以传入 `{reason: "任务结束"}`，正在进行的事件等待会收到带原因的关闭错误。等候关闭事件本身时仍会收到对应对象。Worker 退出、WebSocket 断开或报错也会结束该对象上已无法满足的等待，其他对象的等待不受影响。

要等已经启动的异步回调完成，可用 `await page.removeAllListeners("console", {behavior: "wait"})`。回调抛出的错误会交给这次等待。把事件名换成 `undefined` 可以移除所有事件的监听器。用 `await page.unrouteAll({behavior: "wait"})` 撤销页面路由并等待正在处理的请求。上下文也提供这两个方法。设为 `"ignoreErrors"` 会让进行中的回调继续运行，并忽略它们随后抛出的错误。默认只撤销注册。

也可以先调用 `page.waitForEvent("dialog")`，在收到确认框后决定。拒绝时文档和已有句柄仍可用。接受后可通过 `page.waitForEvent("close")` 确认页面已关闭。`browser.newPage()` 创建的单页上下文在关闭时会直接释放整个上下文。

### 派发页面事件

测试网页的事件处理器时，可用 `locator.dispatchEvent(type, init)`。事件由网页环境构造，`isTrusted` 为 `false`。例如 `await panel.dispatchEvent("wheel", {deltaY: 72})` 会让监听器收到滚轮参数。测试实际滚动可用 `page.mouse.wheel(0, 72)`。触摸事件需要浏览器提供 `TouchEvent`，Firefox 可在创建上下文时设置 `hasTouch: true`。

传递同一个页面对象时，用句柄保留它的身份。下面的 `drop` 处理器能读到 `dragstart` 写入的数据。

```js
const dataTransfer = await page.evaluateHandle(() => new DataTransfer())
try {
    await page.locator("#card").dispatchEvent("dragstart", {dataTransfer})
    await page.locator("#done").dispatchEvent("drop", {dataTransfer})
} finally {
    await dataTransfer.dispose()
}
```

### 表单和富文本

用 `page.getByLabel("数量").fill("25")` 填写表单。标签内的文字也可以定位到关联的输入框。数字框拒绝非数字文本。用 `check()` 或 `uncheck()` 设置复选框时，脚本会先核对控件类型，再决定是否点击。

富文本可将定位器缩小到一个段落。例如 `await page.frameLocator("#editor").locator("p").first().fill("新标题")` 只替换第一段的内容。焦点由外层可编辑区域接收。如果网页把焦点移到其他输入框，脚本会停止这次输入。

### 下拉框和多选框

`await field.selectOption("北京")` 按值或标签匹配。用 `{value: "bj"}`、`{label: "北京"}` 或 `{index: 1}` 指定匹配方式，索引从 0 开始。选项有相同的值时，可以用 `await field.selectOption(await field.locator("option").nth(1).elementHandle())` 选中第二项。已释放的句柄无法使用。

多选框接受数组，例如 `await field.selectOption(["北京", "上海"])`。返回值按页面顺序排列。同一项只选一次。单选框采用页面里第一个符合条件的选项。目标尚未出现或未启用时，操作会等待。传 `null` 或空数组可清空选择。

### 上传与拖放

用 `dragTo` 拖动页面中的元素。起点和终点分别以元素内边距区域的左上角为原点。省略位置时使用可见部分的中心。跨框架拖动时，两个定位器从同一页面或同一个 `Frame` 出发，用 `frameLocator` 进入各自的子框架。

```js
const card = page.getByTestId("card")
const column = page.frameLocator("#board").getByRole("region", {name: "已完成"})
await card.dragTo(column, {sourcePosition: {x: 12, y: 8}, targetPosition: {x: 30, y: 25}, steps: 8})
```

命令行可用 `ch browser drag "#card" "#done" --source-position='{"x":12,"y":8}' --steps=8`。用 `trial: true` 只检查两端是否就绪。若放置区在按下鼠标后才出现，直接执行拖动。网页可以捕获鼠标事件，也可以拒绝接收拖放，操作后应核对页面状态。

`locator.setInputFiles()` 和文件选择器的 `setFiles()` 可以接收已授权的路径，也可以直接传入含 `name`、`mimeType` 和 `Uint8Array` 的内存文件。空数组会清空输入框，`chooser.cancel()` 会保留已选文件。通过 `chooser.element()` 可以取得打开选择器的输入框。出现新的选择器后，先前的选择器不能再操作它。

```js
const note = {name: "note.txt", mimeType: "text/plain", buffer: new TextEncoder().encode("演示")}
await page.locator("input[type=file]").setInputFiles(note)
await page.locator("#drop-zone").drop({files: note, data: {"text/plain": "备注"}})
```

拖放时，页面的 `dragover` 监听器需要调用 `preventDefault()` 接收数据。目标拒绝时会收到 `dragleave`，脚本会抛出异常。内存文件不会写入工作区。路径和内存文件请分开提交。

### 组合定位器

脚本、CLI 和 Rust 的 `Locator::parse` 都支持用 `>>` 串联选择器。例如 `main >> role=button[name="保存"] >> nth=0` 会在主区域的匹配按钮中选第一个。引号、正则和属性值里的 `>>` 按原文处理。`css:light=button` 只搜索当前 DOM 树，普通 CSS 还会搜索开放的 Shadow DOM。跨框架使用 `frameLocator()` 或 `contentFrame()`。本地还可以使用旧式 `text:light`、`id:light` 和 `data-testid:light`。部分 Playwright 服务端会拒绝这些旧式选择器。

CLI 的目标参数和调试器高亮也能直接使用定位器表达式，例如 `page.frameLocator("iframe").getByRole("button", {name: /保存/}).first()`。支持嵌套的 `filter({has, hasNot, hasText, hasNotText, visible})`、`and()`、`or()` 和 `locator()`。可以把脚本的 `locator.toString()` 结果作为一个参数传给 CLI。只解析定位器调用和字面量，不能引用脚本变量。嵌套筛选在当前文档内执行。

用 `article:has(> button:visible)` 查找带可见按钮的文章。用 `*css=article >> text=库存` 保留中间匹配的文章。中间匹配不能与 `nth=` 混用。CSS 的 `:nth-match(button, 2)` 从 1 开始计数，定位器的 `.nth(1)` 从 0 开始计数，两者都选第二个按钮。

`:has-text("保存")` 会检查整个子树，`:text("保存")` 优先匹配包含该文本的最小元素。`:text-matches("^save$", "i")` 使用正则表达式。`:text-is("保存")` 和 `text="保存"` 只检查元素直接包含的连续文本。要精确匹配包含子元素的完整文本，使用 `getByText("保存", {exact:true})`。

布局选择器 `:near()`、`:left-of()`、`:right-of()`、`:above()` 和 `:below()` 按匹配框之间的距离排序。例如 `button:right-of(#name, 60)` 限定右侧 60 个 CSS 像素内的按钮。页面布局变化会影响结果，有稳定角色或测试 ID 时优先用它们。

在可见的浏览器中运行 `const item = await page.pickLocator()`，悬停时会显示边框和定位代码。点击后用 `item.toString()` 查看包含框架路径的定位器，再用 `await item.click()` 执行操作。选取期间网页自己发出的合成点击不能替人选择。按 Esc 或调用 `await page.cancelPickLocator()` 可以取消。

同一次运行在同一浏览器上下文中发起新选取时，前一个选取会收到取消错误。不同上下文可以同时选取。命令行用 `ch browser pick-locator --timeout=60000` 等待一分钟，或用 `ch browser normalize-locator TARGET` 直接转换已有目标。两种命令都返回框架路径 `frames` 和元素查询 `target`。单个浏览器同时最多监听 96 个文档。

要在页面更新后重新定位同一类控件，可用 `const save = await page.getByRef(ref).normalize()`。它会在当前文档中验证候选定位器，优先使用唯一的测试 ID、角色和可见名称，并保留进入子框架的步骤。用 `save.toString()` 查看定位代码，用 `await save.click()` 重新查找并操作。直接使用 `getByRef(ref)` 仍然只指向原节点。通过 Playwright 通道连接时也可用 `normalize()`、`pickLocator()` 和 `cancelPickLocator()`。对端返回的选择器作为数据解析。脚本设置的测试 ID 属性仅在当前运行生效。

单元素定位器操作要求唯一匹配。`page.click("button")`、`page.$("button")` 等旧式字符串查询默认选首项。设置上下文选项 `strictSelectors: true` 后，多项匹配也会使这类操作报错，可给单次调用传 `{strict:false}`。

上下文选项 `locateOnlyVisible: true` 会在定位器取下标前和返回结果前筛选可见元素。要选隐藏的文件输入框，可以明确使用 `page.locator("input[type=file]").filter({visible:false})`。旧式 `page.$$("input")` 仍会列出隐藏元素。两个选项也可以写进配置的 `browser.contextOptions`，或在 `browser open` 传 `--strict-selectors`、`--locate-only-visible`。

`getByRole()` 按无障碍树中的角色查询。收起的下拉框里的选项和没有尺寸的按钮都可以匹配。`aria-hidden="true"` 的控件即使在屏幕上可见，也要传 `includeHidden: true` 才能按角色找到。找到后执行点击仍会检查实际位置和遮挡。

`getByRole("textbox", {name: "姓 名", exact: true})` 按完整的无障碍名称查询。如果同一个输入框有“姓”和“名”两个标签，`getByLabel("姓")` 和 `getByLabel("名")` 都能找到它。`aria-labelledby` 引用的隐藏文字也能参与命名。按 `description` 筛选时优先使用 `aria-describedby` 指向的内容。CyberHand 在计算名称和生成快照时会跳过密码框和识别为敏感输入的值。这无法遮盖网页在其他位置显示的明文。

字符串 `role=button[name="保存"i]` 要求整个名称一致，`i` 仅忽略大小写。`getByRole("button", {name:"保存"})` 默认也能找到“保存草稿”。可以分别限定名称和描述，例如 `page.locator('role=button[name^="Save"i][description$="draft"]')`。两者都支持 `=`、`*=`、`^=`、`$=`、`~=` 和 `|=`，正则表达式只配合 `=` 使用。

CyberHand 还支持 `role=button[busy]` 和 `role=link[current]`，分别检查 `aria-busy` 和 `aria-current` 是否为 `true`。通过 Playwright 通道连接时会将这些条件转换为 CSS 交集。

用 `locator.visible()` 保留每次查询时可见的元素。等待自定义条件时，可传入同步或异步函数。下面的等待在按钮被网页替换后仍会查找新按钮。条件函数在页面内执行，额外数据通过第二个参数传入。

```js
const menu = page.getByRole("button", {name: "菜单"}).visible()
await menu.click()
await menu.waitForFunction((button, state) =>
    button.getAttribute("aria-expanded") === state, "true", {timeout: 3000})
```

`locator.waitForFunction()` 成功时返回 `undefined`，条件抛错时立即失败。`page.waitForFunction()` 和 `frame.waitForFunction()` 返回满足条件的值的句柄。默认在浏览器的动画帧上重试，也可以在第三个参数传 `{polling: 100}` 每隔 100 毫秒检查一次。页面导航后会在新文档里继续检查，之前的对象句柄会过期。

`timeout: 0` 取消这项等待的时限，脚本自身的时间和停止限制仍生效。传入 `{signal: controller.signal}` 后，同一脚本里的 `controller.abort(reason)` 只取消这次等待。

要逐行取表格的第二列，在 `nth(1)` 之后调用 `within()`。每个父元素都会单独计算一次子查询。组合定位器、`filter({has})` 和 `filter({hasNot})` 要在同一页的同一框架内使用。

```js
selectors.setTestIdAttribute("data-qa")
const rows = page.getByRole("row")
const cells = page.getByRole("cell").nth(1).within(rows)
const marks = await cells.highlight({style: {outlineColor: "blue"}})
const values = await cells.allInnerTexts()
await marks.dispose()
return values
```

测试 ID 属性只影响本次脚本或工作流中之后创建的 `getByTestId()` 定位器。用 `selectors.setTestIdAttribute("data-qa,data-test")` 同时匹配两个属性。用 `locator.hideHighlight()` 清除匹配元素的高亮，或用 `page.hideHighlight()` 清除当前文档中的全部高亮。释放旧句柄会保留后来覆盖在同一元素上的新标记。

注册的选择器引擎只在当前脚本或工作流中生效。工厂在浏览器里执行，不能引用脚本外层变量。默认可以读取页面自己的 JavaScript 对象，`contentScript: true` 选择隔离环境。混合使用两种引擎的同一条定位器会在页面环境求值。引擎可保留同一文档内的状态，导航后重新创建。

```js
await selectors.register("field", () => ({
    queryAll(root, key) {
        return Array.from(root.querySelectorAll("[data-field]"))
            .filter(el => el.dataset.field === key)
    }
}), {contentScript: true})
await page.locator("field=email").fill("buyer@example.org")
```

也可以传入工厂源码、`{content: source}` 或 `{path: "selector.js"}`。文件必须在已授权目录内。只注册可信代码，选择器参数会作为独立的文本传递。

### 脚本调用日志

在 `chromium.launch`、`connect`、`connectOverCDP`、`launchPersistentContext` 或 `browser.newContext` 传入 `logger`。上下文可覆盖浏览器的日志接收器。接收器只留在当前解释器内，不发给浏览器。消息包含操作名和开始、成功或失败状态，不记录参数、页面内容或异常正文。需要逐帧检查时使用追踪。

```js
const calls = []
const logger = {
  isEnabled(name, level) { return name === "api" && level === "info" },
  log(name, level, message) { calls.push(message) }
}
const app = await chromium.launch({ logger })
try {
  const tab = await app.newPage()
  await tab.title()
} finally {
  await app.close()
}
return calls
```

### 浏览器控制台

在脚本里执行 `await page.context().exposeConsoleApi()`，即可在当前上下文的页面和框架中使用 `window.playwright`。对已加载的文档和后续导航都有效。连接 CyberHand 服务端的 Playwright 客户端也可以调用 `_exposeConsoleApi()`。页面已经定义了 `playwright` 时会保留它。

在开发者工具控制台输入下列代码，可以核对匹配范围，获取定位器和无障碍快照。

```js
const save = playwright.getByRole('button', { name: 'Save' })
save.elements
playwright.generateLocator(save.element)
playwright.ariaSnapshot(save.element)
```

这些查询在页面内执行。请检查复制出的定位器，尤其是网页自己定义了同名对象时。控制台不会获得宿主文件、进程或调试器的控制权。

### 断点、单步和恢复

在脚本里用 `await page.pause()` 暂停。也可以在运行前设置一次断点。暂停不占用浏览器锁，同一控制者可以在另一个终端查看页面。单步会在下一个浏览器操作执行前停下，纯 JavaScript 计算不会触发断点。

脚本内用 `context.debugger` 控制该上下文的页面。调用 `requestPause()` 会在下一次页面操作之前暂停。启动操作后，先等待 `pausedstatechanged` 事件并检查 `pausedDetails()`，再调用 `resume()` 放行或用 `next()` 执行一步。用 `runTo({file, line, column})` 继续到脚本指定位置，行和列可选。恢复时同样会发出事件，未暂停时详情为 `null`。

官方 Playwright 客户端连接 CyberHand 服务端时也可以用 `context.debugger`。每个连接和上下文分别维护暂停状态和调用事件。开启 `apicallsupdated` 详情后，定位器点击会在自动等待结束、发送输入前停下，事件中的 `actionPoint` 是当时的坐标。恢复时重新查找目标。暂停期间可从同一连接执行检查、恢复或取消，关闭页面会取消该页尚未执行的输入。

```js
const dbg = page.context().debugger
await dbg.requestPause()
const stopped = dbg.waitForEvent("pausedstatechanged")
const click = page.getByRole("button", {name: "继续"}).click()
await stopped
const details = dbg.pausedDetails()
await dbg.resume()
await click
return details
```

```sh
ch browser -s work pause-at checkout.js:12
ch browser -s work run-code --filename=checkout.js
```

连接 Playwright 服务端后，脚本调用 `context.debugger.requestPause()` 会使用该上下文的远程调试器。此后 `page.pause()` 也在服务端暂停。可以通过同一个调试器读取源码位置、单步和恢复，`await context.debugger._enable()` 开启服务端调用事件与输入坐标。脚本退出会释放自己的暂停和待执行的单步。未使用远程调试器或录制面板时，`page.pause()` 继续使用本地调试控制。

在另一个终端使用相同的控制者和会话名。用 `debug-status` 查找源码行、标签和 `pauseId`。用 `step-over` 单步，`pause-at checkout.js:26` 继续到指定行，`resume` 继续运行。自动控制时在恢复命令中加上 `--browser-id=实例UUID --pause-id=暂停UUID` 防止过时的指令生效。内联脚本的文件名是 `run.js`。用 `pause-next` 在下一次操作前停下，`clear-breakpoint` 清除尚未命中的断点。

Harness 的 `/tasks` 支持继续、单步和停止。命令行用 `chh tasks` 查看浏览器的 `id` 和 `debug.pauseId`，再用 `chh browser-resume 实例UUID 暂停UUID [--step]`。MCP 从同一对话并发发送 `browser_debug_status`、`browser_resume`。恢复工具可传 `pauseId`，再按需选用 `step` 或 `location`。

### 人工接管与批注

`ch browser show` 在新的临时浏览器里打开当前 CLI 控制者的会话网格。指定 `-s work` 可锁定这次打开的实例。同名会话重开后，旧面板无法操作新实例。选择卡片和标签，点击画面即可接管键鼠。按 Escape 或切出窗口释放。接管期间该实例会拒绝自动操作，建议先用「Pause next」在下一次脚本调用前暂停。释放后可在面板上单步或继续。

接管会中断当前标签上正在执行或暂停的键鼠操作，松开自动化按住的键和按钮。已送达网页的事件仍然有效，松开鼠标也可能触发点击，重试前先查看页面。页面跳转后要等预览刷新才能接管。

同一标签上，按下和松开应由同一次 `run` 完成。脚本退出会释放自己按住的键和按钮。其他脚本仍可读取页面，但在按键或拖动结束前不能向该标签发送输入。直接 CLI 的 `keydown` 和 `keyup` 可以分两条命令执行。

```sh
ch browser --controller review -s work show
ch browser --controller review -s work show --annotate --filename=feedback.png
ch browser --controller review show --kill
```

Harness 的浏览器在浮窗里管理。用 `/tasks` 选择「审阅」，或用 `chh browser-show 实例UUID`。同一实例只开一个审阅窗口。`chh browser-show 实例UUID --close` 只关闭窗口，停止该浏览器也会关闭对应窗口。接管期间 `chh tasks` 显示 `debug.manual`，释放后才能继续脚本。

`show --annotate` 冻结当前标签的截图和无障碍树，等待你画框、加箭头或写意见。提交后返回带批注的 PNG、结构化标记、文字和原始无障碍树。只使用批注链接无法操作页面。加 `--timeout=毫秒` 可限制等待时间。关闭窗口或取消不会提交意见。`show --kill` 仅停止本控制者的审阅界面，可加 `--review-id=UUID` 选择一个。

面板仅在本机回环地址提供服务。`show --no-open` 返回私有链接，`show --port=端口` 在前台等待并将链接写到标准错误。批注模式使用 `--no-open` 时也写到标准错误。不要把链接发给网页、模型或无关人员。30 分钟没有有效请求时服务自动关闭。

启用了 `mcp --browser` 的客户端可用 `browser_annotate` 请求人工批注。无图形界面的宿主可在启动时加 `--browser-review-stdio`，从私有标准错误读取本地链接。取消 MCP 请求会让链接失效。

### 录制和回放

在需要演示的标签上执行 `recording-start`，操作页面后用 `recording-read` 检查步骤。用 `recording-stop` 获取页面函数，或指定一个新文件保存。录制会忽略网页合成的点击，浏览器接收的自动化输入也会被录入。脚本中的 `page.recording.start()`、`read()`、`stop()` 也使用这一机制，脚本启动的录制只允许本次运行读取或停止，退出时自动释放。命令行启动的录制可以跨命令使用，脚本中的操作会被录入，但脚本不能结束这次录制。

要把同一上下文中的多个标签和弹窗录成一个程序，可在打开第一页之前调用 `context.recording.start()`。不需要打开面板。默认生成可交给 `ch run` 的程序，也可用 `language` 选择下文的其他语言和测试框架。保存前请审阅网址、表单内容和动作，回放时另行提供 `inputs` 列出的敏感值。

```js
await context.recording.start({ language: "cyberhand" })
const page = await context.newPage()
await page.goto("https://example.org")
const preview = await context.recording.read()
const program = await context.recording.stop()
if (program.truncated) throw new Error("录制超出容量")
return program.code
```

可给 `start(options, sink)` 传入可选监听对象。其 `actionAdded`、`actionUpdated`、`signalAdded` 方法分别接收页面、动作或信号数据和生成的代码。读取后继续累积，超过容量会标记 `truncated`，不返回残缺的程序。单页录制和上下文录制可以并存。脚本也支持 Playwright 的 `_startRecording(options, sink)` 与 `_stopRecording()`。

命令行在三个录制命令上都加 `--context-wide`，可同时用 `--isolated-context=名称` 指定上下文。MCP 的 `browser_start_recording`、`browser_read_recording`、`browser_stop_recording` 使用 `contextWide: true` 和可选的 `context`。Rust 的 `Browser` 和 `PlaywrightBrowser` 都提供 `start_recording`、`read_recording`、`stop_recording`，后两个方法返回 `RecordedProgram`。

画布点击会保存相对于画布的 CSS 像素位置，其他控件在回放时重新定位。点击会保留鼠标键、修饰键和连击次数。录制普通文本编辑时按输入结果合并，非编辑区域的快捷键和单键操作记录为 `press`。

连接远程 Playwright 服务端后，同一上下文中的多个标签可以分别开始和结束录制。最后一项录制停止时才会解除上下文订阅。回放函数由 Rust 根据结构化动作和定位器生成，忽略服务端附带的代码。对端没有明确标记为非敏感的填充值都需要在回放时传入，包括官方服务端录制的普通文本。遇到无法转换的操作时，只保留此前的步骤，并返回 `truncated: true`。

在带界面的原生浏览器中，用 `ch browser show-recorder --options='{"mode":"recording"}'` 打开录制面板。默认针对当前标签所在的上下文，可用 `--isolated-context=名称` 指定其他上下文。点击面板里的关闭按钮或执行 `ch browser close-recorder` 结束。脚本用 `await context.showRecorder({mode:"recording"})` 和 `await context.closeRecorder()`。嵌入 Rust 程序时使用 `Browser::show_recorder`、`RecorderOptions` 和 `Browser::close_recorder`。启用浏览器控制的 MCP 提供 `browser_show_recorder` 与 `browser_close_recorder`。扩展连接无法创建面板所需的独立窗口。

通过 Playwright 通道连接带界面的服务端时，脚本可以用 `await context.showRecorder({mode:"recording"})` 请求打开服务端的录制器。连接有界面的 CyberHand 服务端时，Playwright 客户端也可以用 `await context._showRecorder({mode: 'recording'})` 打开交互式录制器。面板在浏览器所在的机器上打开，使用独立的临时上下文，不会出现在客户端的页面列表中。选 **Pick locator** 后点击目标可复制定位器，这次点击会被拦截。选 **Record** 继续记录，选 **Stop** 解除页面监听。可用 **Pause next**、**Step** 和 **Resume** 调试同一连接的操作。

传入 `mode: 'inspecting'` 可从拾取模式开始。`testIdAttributeName` 指定测试属性，`language` 选择生成代码的语言，`pauseOnNextStatement` 在下一步暂停。面板只保留最近 1024 条、合计 512 KiB 以内的操作。用 **Copy** 复制代码，远程调用不能通过 `outputFile` 或 `saveStorage` 写入宿主文件。通过 Playwright 通道打开面板时，面板与同一连接、同一上下文的程序化录制互斥，关闭面板或断开连接会清理监听。

录制器会为每个标签分别处理导航。通过 `goto` 发起的跳转单独录制。点击、按键或表单操作后 5 秒内网页自己触发的跳转由该动作带出，此时在地址栏手动输入的新地址也可能被省略。面板只把不含账号、查询参数和片段的 HTTP 或 HTTPS 地址写进程序。回放前请检查导航步骤。

在 **Assert** 区选择 **Visible**、**Text**、**Value or checked** 或 **ARIA snapshot** 后，点击页面上的目标即可添加断言。拾取不会激活目标。可连续选取，用 **Record** 恢复普通录制。值断言会读取输入框、文本区或下拉框的当前值，复选框和单选框则记录点击前的勾选状态。密码、文件和标记为敏感的字段不提供值断言。选择无障碍快照时会略去链接地址和临时焦点，仍需检查页面中可见的文字和表单数据。

本机面板可以用 `assertingVisibility`、`assertingText`、`assertingValue` 或 `assertingSnapshot` 作为初始模式。连接官方服务时请用 `recording` 或 `inspecting` 打开面板，再在面板里选断言。独立 JavaScript 程序包含断言时还需 `@playwright/test` 提供 `expect`，CyberHand 脚本可以直接用内置断言。

用 `device`、`launchOptions` 和 `contextOptions` 调整生成程序的环境。这三个选项只影响回放代码。例如 `await context.showRecorder({mode:"recording", language:"playwright-test", device:"Pixel 7", contextOptions:{locale:"fr-FR"}})` 会生成法语设备测试。启动选项限 `headless`、`channel` 和 `slowMo`。上下文选项限屏幕与视口、设备像素比、移动和触摸模式、语言和时区、配色、用户代理、定位和权限、离线、JavaScript、下载及服务工作线程策略。测试框架管理的启动参数由运行器决定。

连接 CyberHand 服务端的 Playwright 客户端可通过 `BrowserContext` 的 `startRecording` 和 `stopRecording` 通道订阅整个上下文。`recorderEvent` 区分新增动作、更新动作和弹窗、下载、对话框信号。每次订阅单独合并连续输入和双击，包含随后新开的页面，停止或断开一个订阅不影响其他订阅。敏感输入和本地文件用 `inputs` 占位，录制事件不会附带这些值。

Chromium、Firefox 和 WebKit 都在各个框架的隔离环境中记录操作。单页模式只记录所选标签的输入。录制开始前已编辑的文字即使在录制期间失去焦点，也不会被当成新编辑。跨源框架按同级框架的顺序定位，回放前请检查页面结构是否变化。

```sh
ch browser recording-start
ch browser recording-read
ch browser recording-stop replay.js
ch browser run-code --filename=replay.js --arg-file=inputs.json
```

导出结果的 `inputs` 列出需要补充的参数名。识别为密码、验证码的输入、上传文件和部分带敏感参数的网址会用占位符代替。按参数名准备 JSON 对象，例如 `{"secret1":"测试值"}`。没有参数时可省略 `--arg-file`。参数不全时回放会在执行操作前报错。普通表单、网址和元素文字仍可能含有隐私信息，分享或回放前应检查代码。若 `truncated` 为真，请分段录制。回放会实际操作网页。

### 模拟网页时间

在导航前安装时钟，加载结束后再暂停。独立浏览器中，同一上下文的页面、框架和弹窗共享时间，包括之后打开的页面。扩展连接只控制获准的当前标签和它的框架。宿主的脚本超时、`waitForTimeout`、停止和调试继续使用真实时间。

```js
const clock = page.clock
await clock.install({time: new Date("2026-01-01T08:00:00Z")})
await page.goto("https://example.org/")
await clock.pauseAt("2026-01-01T08:05:00Z")
await page.evaluate(() => {
    window.count = 0
    setInterval(() => count++, 1000)
})
await clock.runFor(3000)
await clock.fastForward("01:00")
const count = await page.evaluate(() => window.count)
await clock.reset()
return count
```

上例返回 4。`runFor` 按顺序触发每次到期的回调，`fastForward` 一次跳到目标时间，每个已到期的定时器最多触发一次。`pauseAt` 同样跳转并暂停。`resume()` 从当前时间恢复流逝。数字时长单位为毫秒，脚本字符串时长可写成 `"08"`、`"01:00"` 或 `"02:34:10"`。

只需要固定日期时，用 `setFixedTime(time)`，日常定时器仍可运行。用 `setSystemTime(time)` 修改日期，不触发额外回调。`status()` 查看时间和暂停状态，未设置时返回 `null`。`reset()` 丢弃模拟定时器并恢复原生时间。上下文中的设置可以跨脚本复用。用 `context.clock` 可在创建第一个页面之前设置。

CLI 用 `clock-install [时间]`、`clock-pause-at 时间`、`clock-run-for 毫秒`、`clock-fast-forward 分:秒`、`clock-set-fixed-time 时间`、`clock-set-system-time 时间`、`clock-resume`、`clock-status` 和 `clock-reset`。绝对时间可用 Unix 毫秒、日期或带时区的 ISO 时间。MCP 的 `browser_clock` 接收 `operation` 为脚本方法名，按需传 `time` 或 `ticks`。对已打开的标签建议在断开前主动重置，扩展一旦撤销授权便不能继续清理页面。

### 应用插桩覆盖率

应用构建时使用 Istanbul 插桩并提供 `window.__coverage__`，再执行 `ch browser tracing-start --coverage`。脚本用 `context.tracing.start({coverage:true})`，MCP 用 `browser_start_tracing` 的 `coverage` 选项。也接受 Playwright 脚本的 `_coverage`。页面没有提供插桩数据时，追踪包不含覆盖率文件。

每个保留的 ZIP 中，`trace.coverage` 按源文件记录语句、函数和分支命中数。分段开始前已发生的命中不计入当前段。采集不会清零页面计数，也不在站点存储中留下记录。每次操作结束、页面离开和停止追踪时采集，渲染进程突然退出可能丢失最后一次采集后的计数。Rust 可用 `IstanbulCoverage::merge` 合并多个条目。文件名来自页面，只用作报告中的标签。

### JavaScript 和 CSS 覆盖率

本地 Chromium、通过 Playwright 连接的 Chromium 和连接 CyberHand 的官方客户端均可使用。每个页面可以同时采集一份 JS 和一份 CSS 覆盖率。一个脚本不能停止 CLI 或另一个控制者在同一页面启动的采集。远程采集的源码、执行次数和区间由服务端提供。

在同一标签中启动和停止采集。Chromium 可以同时采集两种报告。需要跨命令定位标签时，每次都带上 `--browser-id=实例UUID --tab=标签ID`。

```sh
ch browser coverage-start js --report-anonymous-scripts
ch browser coverage-start css --reset-on-navigation=false
ch browser reload
ch browser coverage-stop js scripts.json
ch browser coverage-stop css styles.json
```

脚本在一次运行内使用 `page.coverage.startJSCoverage({reportAnonymousScripts:true})`、`startCSSCoverage({resetOnNavigation:false})` 和对应的 `stopJSCoverage()`、`stopCSSCoverage()`。脚本退出或取消会清理它启动的采集。MCP 用 `browser_coverage_start` 和 `browser_coverage_stop`，传入 `kind` 为 `js` 或 `css`。不传文件名时直接返回数组。

默认导航后重新统计。关闭重置时会尽量保留之前的数据，渲染进程切换仍可能丢失执行计数。JavaScript 报告按函数和分支给出次数，默认跳过没有 URL 的脚本。CSS 报告包含未使用的样式表，跳过未命名的动态样式。区间按 UTF-16 计数，含起点、不含终点，可用 `text.slice(start, end)` 取出原文。源文件不可用或超出缓存上限时可能只有区间。报告可能含有页面的私有源码。

### 录制和回放 HTTP 请求

`har-start` 记录同一浏览器上下文里的请求，包括之后打开的标签和弹窗。关闭页面或清空日常请求列表后，已录制的数据仍保留到 `har-stop`。只想导出当前页面最近的网络日志时，直接使用 `har-save`。

```sh
ch browser har-start --url-filter="**/api/**" --mode=minimal
ch browser reload
ch browser har-stop api.har.zip
ch browser route-from-har api.har.zip --pattern="**/api/**"
ch browser reload
ch browser unroute
```

脚本能在首个标签创建前开始录制。用 `await recording.dispose()` 或 `await ctx.tracing.stopHar()` 结束同一次录制。也可在 `browser.newContext` 传入 `recordHar: {path: "session.har"}`，在脚本中等待 `ctx.close()` 写完文件。运行取消或未关闭上下文就退出时，未发布的脚本录制会丢弃。文件操作需要工作区权限。

```js
const ctx = await browser.newContext()
const recording = await ctx.tracing.startHar("shop.har.zip", {urlFilter: /\/api\//})
const tab = await ctx.newPage()
await tab.goto("https://example.org")
await recording.dispose()
await ctx.routeFromHAR("shop.har.zip", {url: "**/api/**", notFound: "fallback"})
await tab.reload()
await ctx.close()
```

普通 HAR 默认用 `content: "embed"` 内嵌内容，ZIP 默认用 `"attach"` 单独存放请求体和响应体。`"omit"` 只保存元数据，无法还原正文。普通 HAR 也可用 `"attach"`，可选 `resourcesDir` 指向归档所在目录或其子目录。输出不会覆盖已有文件。默认 `mode: "full"` 保留页面、耗时等诊断信息，`"minimal"` 精简到回放需要的字段。两种模式都可能包含敏感请求头。单个录制最多保留 10,000 条请求，数据预算为 48 MiB。渲染进程未提供正文时会标出 `_error`，不会重新访问网站获取内容。

`page.routeFromHAR` 只在指定页面拦截，`ctx.routeFromHAR` 对上下文生效。同一 URL 按方法、正文和匹配的请求头选择记录。默认中止未命中的请求，`notFound: "fallback"` 会让下一个路由或真实网络处理。Service Worker 已接管的请求可能不会进入路由。

连接 Playwright 服务端回放 HAR 时，文档跳转先在归档内解析，再导航到最终地址。若设置了 `url` 过滤器，需覆盖最终地址。也可在路由回调中用 `await route.redirectNavigation(url)` 把文档导航到指定的 HTTP 或 HTTPS 地址。地址栏和相对链接的基准随之改变。子资源不能调用这个方法。

用 `await page.routeFromHAR("shop.har", {update: true, url: u => u.pathname.startsWith("/api/")})` 更新归档。只有实际到达这条规则的请求才会录入，包括上一个处理器用 `fallback` 改写的请求和后续处理器返回的模拟响应。页面规则优先于上下文规则，同一范围内后注册的优先。录制和回放的 `url` 都接受通配符、正则或函数。

更新默认使用 `updateMode: "minimal"` 和 `updateContent: "attach"`。需要诊断信息或单个 JSON 文件时可选 `"full"` 和 `"embed"`。等 `ctx.close()` 完成后再读取新文件。只有显式更新才允许替换已有的有效 HAR。发布前会重新检查原文件，发现内容已变化会报错。替换不会清理旧附件。

MCP 对应 `browser_har_start`、`browser_har_stop`、`browser_har_save` 和 `browser_route_from_har`。Rust 嵌入方使用 `Browser::start_har` 和 `HarRecording::stop`，自行发布 `HarArchive` 中的资源或调用 `zip()`。用 `read_har` 加载外置资源时，读取回调负责检查文件权限。

### 追踪和离线查看

在同一个浏览器上下文中开始和停止追踪。CLI 和 MCP 默认在操作前后截屏、采集 DOM 结构并记录网络活动。开启快照时，点击、填表和键盘输入还有一个 `action` 阶段，记录实际发送输入前的页面状态。指针操作同时记录命中点。用 `--aria-snapshots` 增加无障碍树，`--screen-snapshots` 将截图明确标记到相应操作的前后阶段。解压 ZIP 后直接打开其中的 `index.html`，可按操作筛选，查看截图、结构、失败原因、请求和控制台消息。

用 `ch trace` 离线查阅 CyberHand 和 Playwright 的 ZIP，或直接检查实时追踪目录中的 `.trace` 文件。选中的文件仅对当前工作目录和控制者生效。通过 `--controller NAME` 区分不同的调用者，用 `--trace FILE` 临时读取另一个文件。筛选后保留原编号。列表命令加 `--json` 可直接得到数组。

```sh
ch trace open checkout.zip
ch trace summary
ch trace actions --errors-only
ch trace action 3
ch trace console --warnings
ch trace requests --failed --method GET
ch trace request 2
ch trace errors
ch trace screenshot 3 --phase after
ch trace snapshot 3
ch trace snapshot 3 --phase action find Save
ch trace snapshot 3 --phase after eval '() => document.title'
ch trace snapshot 3 --serve
ch trace attachments
ch trace attachment 1 -o example.bin
ch trace close
```

运行 `ch show-trace checkout.zip` 打开交互时间线。可以按动作或失败状态筛选，查看点击位置、操作前后页面、录下的无障碍树、源码、日志、请求、错误和附件。拖动预览下沿调整面板高度，按上下键切换动作。源码从追踪包读取，不需要本机有同名文件。

不传路径时可选择或拖入一个 ZIP。也可在命令行指定实时 `.trace` 文件或 HTTP(S) 归档地址。用 `--stdin` 逐行发送路径或地址，关闭输入流时退出。浏览器上传及远程下载限 128 MiB，更大的本地包可直接传路径。查看器只监听回环地址。通过 `--browser cr|ff|wk` 和 `--executable PATH` 选择浏览器，`--port 0 --no-open` 仅输出私有地址。不要分享此地址或敏感追踪包。

快照默认依次选择 `before`、`action`、`after` 中存在的第一个阶段。没有附加命令时优先返回录下的无障碍树。追加 `snapshot`、`find`、`eval`、`screenshot` 等查询时，会创建一次性离线浏览器，在录下的 DOM 副本上执行。浏览器选项 `--browser` 和 `--executable` 放在查询之前。用 `--serve` 仅打印私有回环地址。DOM 录制保存实时表单状态、开放阴影树、构造样式表及子框架对应关系，不采集密码、文件和隐藏输入框的值。截图、网络数据以及页面上其他位置仍可能包含敏感内容。重建时禁用页面脚本和外部请求，只引用已记录的资源。缺失资源、动态画布和动画可能与现场不同，需要对照像素时请用 `trace screenshot`。

动作、控制台和请求支持 `--grep` 正则筛选。截图和附件只写入新文件，默认放在 `.playwright-cli/`。关闭选择不会改动原文件。归档中声明的宿主绝对路径不作为附件来源。请求详情、控制台和截图可能含有私人数据。可用 `ch trace install-skill` 把随程序发布的 CLI 使用指南安装到当前项目。

也可以用 Playwright Trace Viewer 打开原始 ZIP。追踪里的文件引用相对于归档根目录，脚本调用带有源码行号。需要离线验证兼容性时，将 `CH_TEST_TRACE_VIEWER` 指向本机查看器的静态文件目录，其中应包含 `index.html` 和 `sw.bundle.js`。`tests/browser.py` 会在回环地址打开查看器，核对操作、源代码、截图、ARIA 和网络响应。

```sh
ch browser tracing-start --title="购物流程" --aria-snapshots --screen-snapshots
ch browser tracing-group "查看商品"
ch browser click "button"
ch browser tracing-group-end
ch browser tracing-stop-chunk products.zip
ch browser tracing-start-chunk "结算"
ch browser snapshot
ch browser tracing-stop checkout.zip
```

脚本可在第一个页面创建前调用 `await context.tracing.start({screenshots:true, snapshots:{dom:true, aria:true, screen:true}})`，再调用 `group(name)`、`groupEnd()`、`stopChunk()`、`startChunk()` 或 `stop()`。脚本须明确启用需要的快照。用 `stopChunk({path:"example.zip"})` 或 `stop({path:"example.zip"})` 将归档保存到获准目录。省略路径、调用返回句柄的 `dispose()` 或开始新分段时不导出当前段的 ZIP。脚本发起的追踪在该次运行结束时停止。

#### 实时查看

```sh
ch browser open https://example.com --traces-dir=traces
ch browser tracing-start --name=order --live
ch browser snapshot
ch browser tracing-stop-chunk --discard
ch browser tracing-start-chunk "确认"
ch browser tracing-stop receipt.zip
```

运行期间可逐行读取 `traces/order.trace` 和 `traces/order.network`，最后一行以换行符结束后再解析。资源路径相对于追踪目录。下一段的操作写入 `order-chunk1.trace`，网络继续写入 `order.network`。给新段指定另一个 `--name` 会从新的文件名开始，并带上已记录的网络。名称只能是文件名前缀，不能带目录。多个控制者共用目录时请分别命名或省略名称让系统分配 UUID。已有的同名日志会阻止开始录制。

脚本用 `const capture = await ctx.tracing.start({name:"order",live:true,snapshots:true})`，从 `capture.files` 读取相对文件名。MCP 的 `browser_start_tracing` 也支持 `name`、`title` 和 `live`。Rust 宿主通过 `ArtifactDirectories::traces` 和 `ApiTracing::with_directory` 选择目录。关联的 `ctx.request.tracing` 使用浏览器的追踪目录。

指定目录后，普通追踪也会写入中间文件。`--discard` 或脚本省略导出路径时，普通模式清理本段操作日志和截图，保留网络日志与共享资源。`live:true` 保留这些中间文件，包括脚本中断前已写入的数据。没有配置目录时，实时模式的回执带有私有临时目录 `temporaryDirectory`，该目录只在追踪期间有效。需要保留记录时请配置目录或导出 ZIP。

浏览器按上下文连续记录网络。每个分段包含自开始追踪以来的网络记录和正文，供后续快照还原此前加载的资源，也包括分段之间的请求。操作、控制台和截图只属于所在分段。API 客户端的网络记录也按段隔离。

追踪可能包含表单、截图、网络凭据、页面文字和响应正文。脚本显式指定 `sources:true` 时还会附带执行的脚本。请求结束时从原连接读取正文，读取完成前关闭标签或回收缓存可能导致正文缺失。网络记录和分段均有容量上限，导出结果中 `truncated:true` 表示记录不完整。DOM 仅用于检查结构，不会执行其中的脚本。

### Chromium 性能追踪

可以在本地 Chromium 或通过 Playwright 协议连接的独立 Chromium 中为 DevTools 的 Performance 面板录制原生 JSON。指定页面后使用该页面的调试连接，省略页面则使用浏览器连接。用 `screenshots: true` 录制画面。自定义 `categories` 会替换默认分类，前缀 `-` 表示排除。

```js
await browser.startTracing(page, {screenshots: true, path: "perf/load.json"})
await page.goto("https://example.org")
const bytes = await browser.stopTracing()
return {size: bytes.length}
```

文件路径可选，需要工作区授权。缺少的父目录会自动创建。停止时返回同一份 JSON 的 `Uint8Array`，可用 `bytes.toString()` 读取文本。脚本单个返回缓冲区最多 24 MiB，仍受本次运行的堆预算限制。长时间录制可缩短采样区间或减少分类。Rust 宿主用 `Browser::start_tracing` 和 `ChromiumTrace::stop` 获取原始字节，收集上限为 64 MiB。

CyberHand 服务端只允许单个客户端在使用临时配置、未加载用户扩展的独立 Chromium 进程中录制性能追踪。通过 `bind` 发布的浏览器不提供这项权限。连接其他 Playwright 服务端时，CyberHand 在取回文件前核对目标。尚未打开过页面的远端上下文无法核验，需先创建页面。远端必须可信，并且允许查看整个进程的性能数据。

Chromium 的性能追踪覆盖整个进程，即使指定页面也可能包含其他标签的数据。每个进程同时只能录制一次。脚本不能追踪通过扩展或 CDP 接入的浏览器，存在其他控制者的私有上下文时也会拒绝录制。发现其他控制者的私有目标、脚本退出或取消时，尚未发布的录制会被丢弃。使用 Rust 原生接口时，宿主须确认有权查看整个进程。

### 视频和帧流

Chromium、Firefox 和 WebKit 都支持单个标签录制、上下文录制和实时 JPEG 帧回调。跨文档导航后仍继续录制同一标签。上下文已启用录制时，订阅该页的帧会共用浏览器的画面流，取消订阅后上下文仍继续录制。

在要录制的标签上执行以下命令。开始时指定文件名，停止时才写入文件。`.webm` 使用 VP9，`.mp4` 使用 AV1。录制使用浏览器的页面帧，不包含桌面、地址栏和音频。浏览器静止时保留上一帧的显示时长。过载时回执中的 `droppedFrames` 会报告编码队列丢弃的帧数。

```sh
ch browser video-start demo.webm --size=1280x720 --fps=25
ch browser video-chapter "商品搜索" --duration=1200
ch browser video-show-actions --position=bottom-right --highlight-style="outline: 2px solid #30a"
ch browser click "button"
ch browser video-hide-actions
ch browser video-stop
```

动作标注和章节会显示在当前页面。动画指针在点击前移动约 800 毫秒，定位器目标移动后操作会报错。使用 `video-show-actions --cursor=none` 可关闭指针动画。录制的宽高向下取偶数，保持页面比例并填充黑边。关闭标签前请先停止录制。

脚本使用 `page.screencast.start({format:"webm", size:{width:800,height:600}})` 和 `stop()`。只需观察时可以传入 `{onFrame: async ({data, timestamp, viewportWidth, viewportHeight}) => { … }}`，`data` 是 JPEG 字节。回调在脚本等待浏览器操作时运行，繁忙时只保留最新一帧。脚本也可以调用 `showChapter`、`showActions`、`hideActions`、`showOverlay`、`hideOverlays` 和 `showOverlays`。自定义叠层支持基本文字标签及部分样式，无外部资源或脚本。

要给整个上下文录制，在新建上下文时传入 `recordVideo`，也可以把它放进预设的 `contextOptions`。每个标签和弹窗都单独生成一个随机命名的 WebM，和当前选中的标签无关。关闭标签或上下文时会等待原件写入。下面的例子需要浏览器文件权限。

```js
const ctx = await browser.newContext({
    recordVideo: {dir: "videos", size: {width: 800, height: 450}, fps: 25}
})
const tab = await ctx.newPage()
const movie = tab.video()
await tab.goto(args.url)
const copy = movie.saveAs("preview.webm")
await ctx.close()
await copy
return await movie.path()
```

未启用录制时 `page.video()` 返回 `null`。同时省略 `dir` 和 `artifactsDir` 时原件放在临时目录，浏览器关闭后清理。在关闭页面后调用 `movie.delete()` 只删除该页的原件。CLI 脚本可以使用授权目录或预设里的目录，或用 `await movie.saveAs()` 获取临时副本的文件信息。录像可能包含表单和登录信息，请按需启用并保管好输出目录。

### 框架、Worker 和页面回调

按元素定位框架时使用 `page.frameLocator("iframe").getByRole("button")`。需要操作整个文档时，用 `page.frame("名称")`、`page.frame({url: /checkout/})` 或 `page.frames()`。同一个框架跨源导航后仍可使用，原文档的元素句柄会失效。`page.workers()` 列出页面的专用 Worker。创建事件可能早于 Worker 脚本的执行，需要等待应用自己的就绪信号。

Chromium、Firefox 和 WebKit 都支持 `worker.evaluate()`、`worker.evaluateHandle()`、`worker.waitForConsoleMessage()` 和 `worker.waitForWebSocket()`。用 `socket.worker()` 或 `message.worker()` 区分同一页面的不同 Worker。Worker 终止或所属文档被替换时，未返回的求值会失败，原有句柄随之失效。Rust 端用 `Page::workers()` 列出实例，再把返回的 ID 传给 `Page::evaluate_worker()`。

`waitForSelector()` 默认返回第一次通过可见性检查的元素句柄。设置 `{state: "attached"}` 还可匹配隐藏元素。等到 `hidden` 或 `detached` 时返回 `null`。`handle.waitForElementState("stable")` 检查连续两帧的位置和大小。元素被替换后，旧句柄满足 `hidden`，等待它变为 `visible` 会报错。

`evaluateHandle()` 可保留页面里的对象，`locator.elementHandle()` 可固定某个元素。句柄可以作为同一执行环境的求值参数，使用完调用 `dispose()`。定位器在每次操作时重新查找元素，适合页面重新渲染后的交互。

给当前文档添加脚本或样式时，可在页面或框架上调用 `addScriptTag()`、`addStyleTag()`。在 `url`、`content`、`path` 中选一项。`url` 由浏览器加载，`path` 由宿主在授权的输入目录中读取。两种方法都返回元素句柄。`dispose()` 释放句柄，样式仍然有效。要撤销样式，可以先移除节点。

```js
const sheet = await page.addStyleTag({content: ".banner { display: none }"})
try {
    await page.addScriptTag({type: "module", path: "report.js"})
    await page.waitForFunction(() => window.reportReady === true)
} finally {
    await sheet.evaluate(node => node.remove())
    await sheet.dispose()
}
```

外部资源加载失败会抛出异常。内联或从文件加入的模块可能还在加载依赖，等待业务条件通过后再读取结果。

用 `exposeFunction()` 允许页面调用本次脚本的闭包。`exposeBinding()` 还会提供来源信息。示例只向顶层文档提供计算结果。

```js
const multiplier = 3
const binding = await page.exposeBinding("multiply", ({frame}, n) => {
    if (frame !== page.mainFrame() || !Number.isFinite(n)) throw Error("Invalid call")
    return multiplier * n
})
try {
    return await page.evaluate(() => window.multiply(7))
} finally {
    await binding.dispose()
}
```

页面级绑定会安装到子框架，上下文级绑定还会安装到新标签。所有网页输入都应视为不可信数据，特别要避免直接转发到文件、命令或代理工具。绑定和对象句柄随脚本结束而释放。

只想给一段页面代码传入回调时，在 `evaluate()`、`evaluateHandle()` 或 `addInitScript()` 的第三个参数中显式开启 `exposeFunctions`。回调在本次脚本中运行，网页会得到一个 Promise。参数还支持类型数组、ArrayBuffer、BigInt、日期、正则和循环引用。

```js
const rate = 3
const value = await page.evaluate(async ({convert}) => {
    return await convert(14)
}, {convert: n => rate * n}, {exposeFunctions: true})
```

求值回调在主框架切换到新文档时释放。`addInitScript()` 可以跨导航，带回调的注册随本次脚本结束释放，纯页面代码可跨脚本保留。调用返回对象的 `dispose()` 可停止向后续文档注入并撤销关联的回调，已经执行的页面代码仍然生效。

Chromium 可用 `context.serviceWorkers()` 列出当前上下文中运行的 Service Worker，或者在注册前订阅 `serviceworker` 事件。它们可以在最后一个页面关闭后继续运行，也可能被浏览器回收。通过只分享标签页的扩展连接时，不授予整个上下文的 Worker 权限。

```js
const ctx = page.context()
const ready = ctx.waitForEvent("serviceworker", w => w.url().endsWith("/sw.js"))
await page.evaluate(async () => {
    await navigator.serviceWorker.register("/sw.js")
    await navigator.serviceWorker.ready
})
const worker = await ready
return await worker.evaluate(() => self.registration.scope)
```

新注册需要安全来源，例如 HTTPS 或 localhost，示例假定站点提供 `/sw.js`。Worker 可以求值、创建句柄、监听控制台和 WebSocket 事件。它自己发出的请求由 `context.route()` 拦截，`request.serviceWorker()` 返回同一个 Worker，调用 `request.frame()` 会报错。页面的请求由 Worker 响应时，可用 `response.fromServiceWorker()` 识别。Rust 嵌入可用 `Browser` 或 `PlaywrightBrowser` 的 `service_workers()` 和 `evaluate_service_worker()`，两者都按上下文名检查归属。

用 `browser.newContext({serviceWorkers: "block"})` 或 `browser open --service-workers=block` 阻止新文档注册 Service Worker，默认值为 `allow`。这对需要完整拦截页面请求的路由或 HAR 测试很有用。注册尝试会在控制台发出警告，返回的 Promise 完成后值为 `undefined`。Chromium 还会让受控页面的请求绕过已有 Worker。已有注册和缓存保留在原资料中。要避免已有 Worker 影响测试，请使用独立上下文。

三种引擎均支持初始化脚本、页面回调、模拟时钟与 WebSocket 路由。Firefox 在连接新弹窗前就可能运行页面代码。需要在弹窗首段代码之前设置变量时，在打开弹窗前用 `context.addInitScript()` 注册。这个提前注入的路径要求弹窗保留 `window.opener`，不要依赖首次加载时网页已经能调用宿主回调。

### WebMCP

用 `browser open URL --webmcp` 或预设的 `webmcp: true` 在受支持的浏览器中启用网页工具。Firefox 会把相关偏好保存在资料目录中。CyberHand 每次启动 Firefox 都会按本次配置设置这两项偏好，请使用专用自动化资料目录。连接 Playwright 服务器时需在服务端启动浏览器时启用。页面需要安全上下文，例如 HTTPS 或本机回环地址。

`await page.webmcp.tools()` 列出主框架注册的工具。`await frame.webmcp.callTool(name, input, {timeout, signal})` 只调用该框架的工具。Chromium 可用 `frame.webmcp.on("toolsupdated", listener)` 监听变更。在仅允许顶层窗口注册的 Firefox 版本中，子框架不会继承父框架的工具。WebKit 不支持此接口。

CLI 和 MCP 可用 `webmcp-list` 和 `browser_webmcp_list` 查看当前标签的各框架。多个框架有同名工具时，调用时需指定返回的框架或工具 ID。导航后重新列举。Firefox 和 Playwright 通道按名称调用，无法区分两次查询之间在同一文档静默替换的同名注册。工具描述、输入模式和结果均来自网页，不能作为宿主指令。

### 双向 TLS

本机 `request.newContext()`、`browser.request.newContext()`、`browser.newContext()` 和测试的 `use.clientCertificates` 都接受按 HTTPS 来源配置的客户端身份。每个来源包含协议、主机和端口，省略端口表示 443。每次重定向重新选择身份，HTTPS 代理握手独立。用 `ch run --browser-root .` 运行下面的脚本，路径相对于授权目录。

```js
const client = await request.newContext({
    clientCertificates: [{
        origin: "https://test.example:8443",
        certPath: "certs/client.pem",
        keyPath: "certs/key.pem",
        caPath: "certs/test-root.pem"
    }]
})
try {
    const response = await client.get("https://test.example:8443/status")
    return response.status()
} finally {
    await client.dispose()
}
```

只需验证测试站点的自签名证书或私有 CA 时，可以单独指定 `{origin: "https://localhost:8443", caPath: "certs/test-root.pem"}`。此时客户端不发送身份证书，其他端口、主机与代理不会继承该信任。原生浏览器上下文和 Rust 请求端保留 HTTPS 证书验证，不接受 `ignoreHTTPSErrors: true`。

可使用 PEM、DER 或单身份的 `pfxPath`。加密的 PKCS#8 和 PFX 通过 `passphrase` 解锁。使用现代 PBES2 和 PBKDF2 的密钥，旧式 PFX 需先转换。对应的内联字段 `cert`、`key`、`pfx`、`ca` 可传 `Uint8Array` 或 base64 字符串，PEM 也可传文本。每组最多 16 个来源，编码后的证书和密钥合计最多 1 MiB。可选的 `caPath` 或 `ca` 仅替换该来源信任的服务端根证书，始终校验主机名。Rust 中用 `ApiRequestContext::create` 异步导入或用 `new` 同步导入，均传 base64 数据。

本机页面会在用户路由和 HAR 处理后通过 Rust 发出匹配的 HTTPS 请求，单次响应正文最多 16 MiB。此路径不接管 WebSocket 或浏览器证书选择窗口。WebKit 的请求事件可能缺少由网络进程补充的 Cookie。此时不会自行补入浏览器未提供的凭据。需要共享 Cookie 的 API 调用可使用 `context.request`。

通过 Playwright 通道传递身份会把私钥和口令交给服务端。仅为可信的 `wsEndpoint` 在同一宿主预设中显式设置 `allowClientCertificates: true`，Rust 宿主设置 `ConnectOptions::allow_client_certificates`。仅允许本机管道、回环 IP 或 WSS。脚本临时指定地址不能获得此授权。私有根证书字段为 CyberHand 扩展。请勿将证书、私钥、口令写入可共享的脚本或跟踪源码。

### HTTP 请求与路由

检查页面流量时，用 `ch browser requests` 找到请求编号，再用 `request-headers 编号` 或 `response-headers 编号` 查看浏览器提供的完整字段。编号只在当前页面的记录保留期间有效。脚本中的 `request.headers()` 和 `response.headers()` 同步返回事件快照，可能不含浏览器补充的字段。用 `await response.headersArray()` 逐项读取，`await response.headerValues("set-cookie")` 保留同名值，`await response.allHeaders()` 按小写字段名合并。完整字段、HAR 和追踪可能包含 Cookie。

`page.goto()` 返回最终响应。即使没有注册事件监听器，也可以从 `response.request().redirectedFrom()` 逐跳查看之前的请求，用 `await request.sizes()` 区分请求头、请求体、响应头和编码后的响应体大小。浏览器未给出头部字节数时使用估算值。

`httpCredentials` 可指定单个账号或有序数组。每项包含 `username` 和 `password`，建议明确指定 `origin`，包括协议、主机和非默认端口。认证时使用第一项匹配的账号。可用 `context.setHTTPCredentials(...)` 替换，传 `null` 取消配置。浏览器可能保留已经成功的认证，切换账号时请创建独立上下文。单独请求 API 时，未指定来源的凭据仅限最初请求的来源。跨来源重定向不会携带原有认证头。

`page.waitForLoadState()`、`frame.waitForLoadState()` 和 Rust 的 `Page::wait_for_load_state` 使用对应框架的加载事件。`setContent` 会重新开始计时，即使地址保持不变。片段跳转和 `history.pushState` 保留当前文档的加载状态。

`page.goto(url, {waitUntil: "networkidle"})` 和 `page.waitForLoadState("networkidle")` 会等待页面及其子框架首次连续空闲 500 毫秒。达到后，同一文档发起的新请求不会清除这一加载状态。EventSource 长连接、WebSocket 和网站图标请求不阻塞等待。持续请求的页面宜直接等待需要操作的元素。

点击或提交后需要再等一段空闲时间时，可用 CyberHand 的 `await page.waitForNetworkIdle({ idleTime: 300, timeout: 5000 })`。它会等待未完成的请求，并从本次调用或最近一次请求结束中较晚的时间开始计时。`idleTime` 默认 500 毫秒。只关注一个框架时可用 `frame.waitForNetworkIdle()`。对应的本地命令为 `ch browser wait-for-network-idle --idle-time=300`，Rust 方法为 `Page::wait_for_network_idle(Duration::from_millis(300))`。通过 Playwright 服务连接时，统计范围为连接后收到的请求事件。MCP 对应工具为 `browser_wait_for_load_state` 和 `browser_wait_for_network_idle`，都可以指定 `frameId`。

`page.request` 和 `page.context().request` 共享所在上下文的 Cookie，包含 HttpOnly。用 `request.newContext()` 可以在没有浏览器时单独请求 API，也可传入 `storageState` 对象初始化独立副本。在工作流里使用 `w.request`。这些调用通过 Rust 发出，网页的 CORS 规则不会限制它们。只在可信脚本中使用，授权浏览器脚本也意味着允许访问本机能连接的 HTTP 和 HTTPS 服务。

请求方法接受 `signal`。例如 `await client.get("/items", {signal: AbortSignal.timeout(5000)})`。用 `AbortSignal.any([controller.signal, deadline])` 组合手动停止与超时。已经取消的信号会阻止发送。等待期间取消会抛出 `AbortError`，原始原因保存在 `error.cause`。对方已经处理的操作仍可能生效。结束请求上下文或脚本时，Rust 会取消仍在等待的请求。同一次运行最多保留 8 个等待中的请求，较大批次应分组等待。

Rust 请求端通过 TLS 协商 HTTP/2 或 HTTP/1.1。HAR 使用各跳实际协商的协议。通过 HTTPS 代理连接时，外层 CONNECT 使用 HTTP/1.1，内层与目标服务独立协商。

在多台机器上运行时，`request.newContext()` 始终从当前 CyberHand 主机发出请求。`browser.request.newContext(options)` 则选择该浏览器的连接端，使用独立的 Cookie 和代理配置。本机浏览器仍在本机执行。连接 CyberHand 服务端时，远端无需先创建页面。指定的请求头、代理和传入的存储状态会交给该服务端，请只连接可信端点。文件由本机按工作区权限读写。远端拒绝 `newRequest` 时调用会失败。官方浏览器服务器默认限制此操作，可以用 `context.request` 共享已授权的上下文。Rust 使用 `PlaywrightBrowser::new_request_context`，释放时可等待 `dispose()`。

```js
const client = await request.newContext({baseURL: args.origin})
try {
    const response = await client.get("/items", {params: {limit: 10}})
    await expect(response).toBeOK()
    return (await response.json()).map(item => item.name)
} finally {
    await client.dispose()
}
```

请求的 `params` 会追加到网址已有的查询参数后面。`params` 和 `form` 按传入顺序编码。对象形式的 `data` 按脚本的 `JSON.stringify` 序列化。使用 `Content-Type: application/json` 传入字符串时，合法的 JSON 原样发送，其他文本会编码成 JSON 字符串。媒体类型忽略大小写和参数。发送精确字节可用 `Buffer.from(text, "utf8")` 或 `Uint8Array`。

截图、PDF、下载流的数据块和 `await response.body()` 返回解释器内置的 `Buffer`，兼容 `Uint8Array`。例如 `(await page.screenshot()).toString("base64")` 可以直接取得图片的 Base64 文本。

`extraHTTPHeaders` 和单次请求的 `headers` 保留自定义字段名的大小写。同名字段按大小写不敏感匹配，以单次请求为准。`response.headersArray()` 逐项返回 HTTP 响应头，保留原始大小写、重复项及顺序。`response.headers()` 返回以小写名称为键的合并结果。`response.statusText()` 保留服务器提供的状态说明。HAR 与追踪使用同一份响应头和状态说明。

`response.timing()` 的起始时间是 Unix 毫秒时间戳，其他字段是相对毫秒数。复用连接时，未发生的阶段为 `-1`。用 `await response.serverAddr()` 和 `await response.securityDetails()` 读取重定向链最后一跳的对端地址和 TLS 证书信息。普通 HTTP 请求的证书信息为 `null`。

用 `await response.fetchLog()` 查看每一跳的方法、来源和 HTTP 状态，包括认证质询及重定向。日志省略路径、查询参数、请求头和正文，状态说明采用标准文本。释放响应时日志一起失效。

浏览器和请求客户端各自录制。`context.tracing` 只记录浏览器流量，`context.request.tracing` 记录此上下文和其页面通过请求客户端发出的流量。独立客户端也有自己的 `tracing`。一次调用可能对应多条 HTTP 记录，例如重定向。归档可能含请求头、Cookie 和正文，分享前请检查内容。

```js
const api = page.request
await api.tracing.start({snapshots: true})
const har = await api.tracing.startHar("items.har.zip", {urlFilter: "**/items"})
try {
    await api.get("/items")
} finally {
    await har.dispose()
    await api.tracing.stop({path: "api-trace.zip"})
}
```

Rust 调用方可以为每个请求上下文分别创建 `ApiTracing::default()`，调用 `start_har(options)`，把录制器传给 `ApiRequestContext::fetch_traced` 或 `Browser::fetch_traced`。将开始录制时返回的 ID 传给 `stop_har(id)` 即可取得内存中的 `HarArchive`。

`page.route` 优先于 `context.route`。同一层最后注册的规则先运行，`fallback()` 转到下一条规则。上下文规则的 `times` 额度由多个标签共享，包含新开的标签和弹窗。以下脚本在当前页面首次请求商品列表时修改响应。

```js
await page.route("**/items", async route => {
    const response = await route.fetch()
    const items = await response.json()
    await route.fulfill({response, json: items.slice(0, 10)})
}, {times: 1})
await page.reload()
```

用 `route.fulfill({path:"fixtures/items.json"})` 从获准的工作区读取响应。宿主根据扩展名推断常用类型，可以用 `contentType` 或响应头指定类型。`path`、`body`、`json` 只能选一个。`continue`、`fallback` 和 `fetch` 的 `postData` 可传字符串或 `Uint8Array`。下一条规则可以用 `route.request().postDataBuffer()` 读取原始字节。

处理器抛出异常时，注册这条规则的页面或上下文会收到 `error` 事件。尚未决定如何处理的请求会中止。已经回复或传给下一条规则的请求保留先前的决定。没有错误监听器时异常会传回脚本。

表单可传对象、`URLSearchParams`，或用 `FormData` 保留交错的同名字段。`form` 用于文本，文件使用 `multipart`。传入 `File`、`Blob` 或带 `buffer` 的字节对象即可在内存中上传。传 `{path: "fixtures/report.csv"}` 时，Rust 在获准的工作区内读取文件，仅发送内容、文件名和类型。一次调用读取的表单文件合计不超过 10 MiB。

```js
const form = new FormData()
form.append("tag", "before")
form.append("report", new File(["a,b\n1,2\n"], "report.csv", {type: "text/csv"}))
form.append("tag", "after")
const response = await page.request.post(args.url, {multipart: form})
return response.status()
```

脚本结束或中断时释放脚本回调和响应。支持 gzip、deflate 和 Brotli 响应。传入 `maxRetries` 可在连接重置或响应中途断开时重试，请只对能安全重复的操作启用。单次 API 响应正文最多 16 MiB，一次运行保留的响应合计最多 32 MiB。批量请求时及时调用 `response.dispose()`。请求默认检查 TLS 证书。标签扩展无法访问整个浏览器的 Cookie。

`request.newContext({proxy: {server: "localhost:3128", bypass: "localhost,.example.test"}})` 支持 HTTP、HTTPS、SOCKS4 和 SOCKS5。省略协议时使用 HTTP。HTTP 和 HTTPS 代理使用 CONNECT，可在代理对象上分别指定 `username` 和 `password`。SOCKS 代理在代理端解析目标域名。每次重定向都按新主机检查直连列表，域名规则同时匹配该域名及其子域。连接代理失败时请求会报错。

### WebSocket

在打开连接前监听 `page.on("websocket", socket => …)` 或 `worker.on("websocket", socket => …)`。连接的 `framesent` 和 `framereceived` 事件提供 `payload`，文本是字符串，二进制是 `Uint8Array`。还可监听 `socketerror` 和 `close`。

用 `page.routeWebSocket()` 或 `context.routeWebSocket()` 处理接下来由网页创建的连接。默认模拟服务器，不建立上游连接。调用 `connectToServer()` 时由浏览器连接真实服务，未注册消息处理器的方向自动转发。下例只改写页面发出的 `hello` 消息。

```js
await page.routeWebSocket("**/echo", socket => {
    const server = socket.connectToServer()
    socket.onMessage(data => server.send(data === "hello" ? "你好" : data))
})
await page.reload()
```

路由在当前脚本中有效，只接管页面和子框架中注册以后的新连接。Worker 连接支持观察。回调参数和结果受脚本的数据量限制。

## 从任务生成页面操作

CyberHand 在测试中提供 `page.perform(任务, 回放函数?)`。例如先写一个缺少回放函数的步骤，在该步骤之后用普通断言检查结果。

```ts
test('提交表单', async ({ page }) => {
  await page.setContent('<button onclick="this.textContent=42">提交</button>')
  await page.perform('点击提交按钮')
  await expect(page.getByRole('button')).toHaveText('42')
})
```

- 默认 `--run-agents=none` 只调用已有回放函数，缺少回调时报告错误，不需要配置模型。
- `ch test --run-agents=missing` 只为缺少回调的位置生成操作。`--run-agents=all` 也会重新生成已有的内联函数。生成要求任务是字符串字面量，已有函数必须直接写在调用中。
- 生成使用 `agent.model`，也可在命令行指定 `--agent-model 提供商/模型`。仅对可信测试启用。模型会收到任务、页面无障碍快照和先前生成的动作，其中可能包含页面文字和表单值。生成的动作会立即在测试浏览器上执行，建议使用隔离测试数据。

Rust 校验每次回复，允许按角色、文本、标签、占位符和测试 ID 定位，执行点击、悬停、填表、按键、下拉选择及等待显示或隐藏。每个测试尝试最多请求模型 16 次，每个任务最多执行 32 个动作。超时和停止沿用测试运行器的设置。只有操作顺利结束才记录回调，模型返回的代码字符串不会执行。

默认在 JSON 回执的 `sourceUpdates.patch` 提供补丁。审阅后用 `git apply <补丁路径>` 应用，再用 `ch test` 离线回放。生成时只有命令行显式传入 `--update-source-method=overwrite` 或 `3way` 才会改写源文件。回放函数接收当前页面，例如 `await page.perform('点击提交按钮', async page => { await page.getByRole('button', { name: '提交', exact: true }).click() })`，也可用于普通 `ch run` 脚本。

## 初始化测试代理

在项目目录执行。初始化使用当前可执行文件中的模板，不会运行模型或改动全局客户端配置。

```sh
ch init-agents --loop codex -c playwright.config.ts --project web --prompts
ch init-agents --loop harness
ch init-skills --loop agents
```

`init-agents` 从所选配置的目录写入三个角色，分别负责规划、生成和修复。优先复用对应项目里的种子测试。首次创建的 `seed.spec.ts` 打开空页面，可换成自己的测试站点和准备步骤。`--prompts` 另写规划、生成、修复和覆盖检查四个提示样例。

| `--loop` | 角色文件 | MCP 设置 |
| --- | --- | --- |
| `codex` | `.codex/agents/*.toml` | 每个角色单独声明工具 |
| `claude` | `.claude/agents/*.md` | `.mcp.json` |
| `opencode` | `.opencode/prompts/*.md` | `opencode.json` |
| `copilot`（默认）、`vscode` | `.github/agents/*.agent.md` | `.vscode/mcp.json`，Copilot 角色另含服务器定义 |
| `vscode-legacy` | `.github/chatmodes/*.chatmode.md` | `.vscode/mcp.json` |
| `harness` | `.agents/skills/cyberhand-test-*/SKILL.md` | 结果的 `settings.agent` 给出本机绝对路径，可按需合并到受信任的配置中 |

其他客户端需从项目根目录启动 `cyberhand`。命令保留已有文件，结果的 `written` 列出新文件，`preserved` 列出定制过的角色。已有客户端配置与生成内容不同时，`merge` 给出需要合并的条目。先审查内容再授权客户端启动服务。初始化不写 CI 工作流。

`init-skills` 单独安装内置 CLI 指南，覆盖浏览器操作、脚本和测试。默认安装到 `.claude/skills`，`--loop agents` 安装到 `.agents/skills`，不会修改已定制的同名技能。

## 编辑器测试服务

在可信项目中执行 `ch test-server -c playwright.config.ts --port 0`。读取标准输出的 `Listening on ws://...` 整行地址，保持标准输入打开。每个实例只接受一个活动编辑器连接，使用独立的回环端口和随机路径。地址持有者可以运行项目代码，请勿分享。浏览器网页发起的连接会被拒绝。

使用 Playwright 测试服务的 WebSocket 消息格式。先发送 `initialize`，再用 `listFiles` 列出文件或 `listTests` 收集用例。执行 `runGlobalSetup` 后可多次 `runTests`，最后调用 `runGlobalTeardown`。运行时会收到 `report` 事件。设置 `interceptStdio` 后还可接收 `stdio`。支持项目、位置、标题、标签和测试 ID 筛选。用 `pauseAtEnd` 或 `pauseOnError` 保持现场，收到 `testPaused` 后通过 `stopTests` 结束本轮。断开会释放本连接的全局钩子和服务，`closeOnDisconnect` 可同时退出进程。

用 `findRelatedTestFiles` 查询依赖改动影响的测试，`watch` 订阅指定用例文件及导入，或在初始化时设置 `watchTestDirs`。服务内的 `clearCache` 重建依赖索引。独立命令 `ch clear-cache` 检查项目位置并返回持久缓存条目数。测试编译在内存中进行，退出即释放，不清理报告、快照或上次失败记录。

`--preset`、`--test-env`、`--allow-web-server` 和 `--allow-git-info` 由启动者指定。安装浏览器、更新快照和打开编辑器分别需要 `--allow-install`、`--allow-updates` 和 `--editor 可执行文件绝对路径`。编辑器须接受 `--goto 文件:行:列`。客户端的 `reporters` 只接受内置报告器。

若编辑器需要自定义消息格式，启动时加 `--allow-serializer ./editor.ts`。路径相对于测试配置目录。服务器启动时读取这个模块和它导入的项目文件，改动后需重启。编辑器在 `initialize` 中把 `serializer` 设为相同的名字或该文件的绝对路径，省略它可切回内置格式。每次列举、全局准备和运行都有独立的报告器实例。列举和全局准备在响应的 `report` 数组里返回消息，运行中每次调用 `_send` 都发送一个 `report` 事件。

```ts
export default class EditorReporter {
  constructor({ _send }) { this.send = _send }
  onBegin(config, suite) {
    this.send({ tests: suite.allTests().map(t => ({ id: t.id, title: t.title })) })
  }
  onTestEnd(test, result) { this.send({ id: test.id, status: result.status }) }
  onEnd(result) { this.send({ done: result.status }) }
}
```

也支持 `version() { return "v2" }`，此时使用 `onConfigure(config)` 和 `onBegin(suite)`。模块使用内置报告器解释器，不能调用 Node.js 接口。

## 测试代理 MCP

在可信项目里运行 `ch run-test-mcp-server -c playwright.config.ts --headless`。默认使用标准输入输出。用 `--preset NAME` 选择浏览器，`--test-env NAME` 显式传入环境变量。配置里的 `webServer` 启动命令需要服务器启动者授权 `--allow-web-server`。代理不能打开自定义报告器或更新已有快照基线。

- `test_list` 返回测试的 `testId`、标题和位置。`test_run` 接受 `locations` 和 `projects` 数组。单次调试用 `test_debug({test:{id,title}})`，传入列表里的 ID 和原始标题。正文失败且页面仍打开时，可直接读快照和操作现场。
- `planner_setup_page` 和 `generator_setup_page` 可选 `project`、`seedFile`。默认查找名称含 seed 的测试文件，找不到时尝试创建 `seed.spec.ts`。文件中应有一个使用 `page` 夹具并保留页面的测试。它执行完正文就暂停。此时 `browser_*` 工具共用该页面，无法另开浏览器或接管别的会话。
- 用 `planner_submit_plan` 返回结构化计划，或用 `planner_save_plan` 写新 Markdown 文件。生成用例时给 `generator_setup_page` 传入字符串 `plan`，在页面操作中用 `intent` 描述目的。用 `generator_read_log` 获取结果和操作前的定位器。计划和意图会原样保留，请勿包含私密输入。
- `generator_write_test` 的 `fileName` 从配置目录算起，须位于当前项目的 `testDir` 下，符合项目文件匹配规则。生成用例和计划都只写新文件。
- `browser_resume` 或 `browser_close` 继续原用例并返回清理后的报告。启动下一次运行或关闭服务也会释放夹具。每个会话至多保留一个现场，服务同时保留至多八个。普通 `ch mcp` 和 `ch mcp --browser` 都不提供测试代理工具。

## MCP

默认 `ch mcp` 通过标准输入输出只提供桌面截图和显示器列表。在可信客户端里显式启用浏览器。

```sh
ch mcp --browser --browser-preset reader
ch mcp --browser --browser-preset reader --browser-root ./artifacts
```

可在 `--browser` 后指定默认引擎或通道，例如 `chromium`、`chrome`、`msedge`、`firefox` 或 `webkit`。不指定时沿用预设或 Chromium。以下参数由启动服务的人提供，工具不能自行指定可执行文件或资料路径。

```sh
ch mcp --browser chromium --session-name checks --isolated --headless --idle-timeout 600000
ch mcp --browser --config ./checks/browser.jsonc --init-script ./checks/seed.js
```

浏览器 MCP 可读取 `PLAYWRIGHT_MCP_*` 环境变量。命令行优先，其次是环境变量，再使用文件默认值。只运行 `ch mcp` 时不会因环境变量而开启浏览器工具或 HTTP 服务。环境变量里的相对路径以服务工作目录为准。

常用名称有 `PLAYWRIGHT_MCP_BROWSER`、`PLAYWRIGHT_MCP_CONFIG`、`PLAYWRIGHT_MCP_EXECUTABLE_PATH`、`PLAYWRIGHT_MCP_VIEWPORT_SIZE`、`PLAYWRIGHT_MCP_CAPS`、`PLAYWRIGHT_MCP_INIT_SCRIPT`、`PLAYWRIGHT_MCP_TIMEOUT_ACTION`、`PLAYWRIGHT_MCP_OUTPUT_DIR` 和 `PLAYWRIGHT_MCP_CODEGEN`。布尔值用 `true`、`false`、`1`、`0`。用 `PLAYWRIGHT_MCP_WEBMCP=0` 禁用 WebMCP。输入文件、调试连接头和远程连接头分别用 `PLAYWRIGHT_MCP_SECRETS_FILE`、`PLAYWRIGHT_MCP_CDP_HEADERS` 和 `PLAYWRIGHT_MCP_REMOTE_HEADERS`。命令行更换连接目标时不继承原来的握手头。

- `--config` 读取 JSON、JSONC 或 INI，和 `--browser-preset` 二选一。INI 可用点号键（例如 `browser.contextOptions.viewport=1280x720`），也可在 `[browser]` 节下写 `initScript[]=seed.js`。列表每项写一行并用 `[]` 标记。支持 `browser.browserName`、`launchOptions` 和 `contextOptions` 等浏览器设置，以及 `sessionName`、`snapshot`、`timeouts`、`console.level`、`codegen` 和输出选项。文件中的相对路径以配置文件所在目录为准，命令行路径以当前工作目录为准。显式启动参数覆盖文件默认值。工具主动选用命名预设时，使用对应预设的浏览器配置。
- `--caps vision,testing` 在核心工具外只列出坐标操作和测试工具。可选组为 `config`、`network`、`storage`、`pdf`、`vision`、`devtools` 和 `testing`，`--caps core` 仅保留核心工具。不指定时沿用完整目录。也可在配置中设置 `"capabilities":["vision","testing"]`。直接点名未列出的工具会被拒绝。分组用于减少模型看到的工具，脚本仍可执行浏览器操作。
- `--no-webmcp` 或配置中的 `"webmcp":false` 禁用 CyberHand 的 WebMCP 工具、脚本调用和事件订阅，并忽略预设中的启用开关。网页自身可访问的 API 仍由浏览器决定。
- `--session-name` 设置每个对话中的默认会话名。默认情况下，同名会话仍归各自的对话所有。新启动的浏览器默认使用临时资料。`--isolated` 要求临时资料，`--user-data-dir` 明确指定可复用目录。持久目录只供一个实例占用，多个使用者如果先后打开同一路径会读到之前保存的状态。
- 仅在相互信任的客户端之间使用 `--shared-browser-context` 或配置 `sharedBrowserContext: true`。同一 MCP 服务的默认会话会共享浏览器、标签和网站存储，其他命名会话仍按对话隔离。每个客户端单独选择标签，原标签被别人关闭后需要重新选定。共享客户端可修改页面或关闭标签，不能关闭整个共享浏览器。最后一个使用者断开或空闲超时后释放。显式 `--isolated` 或 `browser.isolated: true` 优先，关闭共享。
- `--executable-path`、`--headless`、`--headed`、`--proxy-server`、`--proxy-bypass` 控制本地启动。`--idle-timeout` 以毫秒计，0 关闭空闲回收。
- `--user-agent`、`--grant-permissions geolocation`、`--block-service-workers` 和 `--storage-state FILE` 设置上下文。服务启动时读取状态文件，每个新上下文只导入一次，打开标签不会恢复已经退出的登录。`--init-script FILE` 可指定多个文件，在新文档的网页脚本前执行。配置文件中的等效字段为 `browser.initScript` 数组。

用 `--init-page FILE` 在每个标签首次使用前执行宿主的 JavaScript 或 TypeScript 模块。也可在配置的 `browser.initPage` 数组中按执行顺序指定多个文件。用 `--init-script` 注册的代码在网页的每个文档中运行，`--init-page` 的默认导出函数在内置解释器中接收 `{ page }`，可先设置页面权限、添加路由或调用其他浏览器方法。

```ts
export default async ({ page }) => {
  await page.context().grantPermissions(['geolocation'])
  await page.context().setGeolocation({ latitude: 31.23, longitude: 121.47 })
  await page.setContent('<h1>Ready</h1>')
}
```

模块及其本地导入在服务启动时读取。每个入口只能导入其所在目录及子目录中的模块，不加载 Node.js 包。首次打开时先初始化空白页，再导航到指定地址。已有标签在首次使用时初始化，后续导航不会重复执行。初始化出错会在工具调用中返回错误，部分执行的脚本不会自行重试，可关闭该标签并重开。

普通初始化结束后释放解释器。安装回调或替换截图、PDF、导航、页面内容等方法时，标签可以保留自己的闭包，最多同时保留 16 个这样的解释器。回调由页面操作驱动，仍受单次脚本的资源限制。直接修改任意 JS 属性不会改变 Rust 的全部浏览器接口。

要让首次导航、快照或 `browser_open` 连接指定的浏览器，可在启动服务时选择一种连接方式。连接失败会直接报错。工具如需另开本地浏览器，可用 `browser_open` 显式选择宿主提供的命名预设。

```sh
ch mcp --browser --bind "Invoice review"
ch mcp --browser --endpoint "Invoice review"
ch mcp --browser --endpoint ws://127.0.0.1:9000/path --isolated
ch mcp --browser --cdp-endpoint http://127.0.0.1:9222 --cdp-timeout 15000
ch mcp --browser msedge --extension --session-name invoices --session-color blue
ch mcp --browser chrome --extension cyberhand --background --profile-dir-name "Profile 1"
```

- `--bind [名称]` 把宿主选定的默认浏览器登记到本机 Playwright 浏览器目录，供 Dashboard 或另一个客户端接入。不指定名称时使用 MCP 客户端名，同一服务内同时使用的同名浏览器会追加编号。配置项 `browser.bind` 可填布尔值或名称。显式换用其他预设时不自动登记。浏览器关闭或服务正常退出时撤销登记。
- 登记会允许可读该目录的本机客户端控制共享页面。只在信任这些客户端时启用。登记包含工作目录、标题、浏览器类型、是否无头和私有管道地址，不写入可执行文件路径、资料目录或环境变量。普通工具结果只返回绑定名，控制地址不会出现在会话列表。`browser_unbind` 不能解除宿主的登记。
- `--endpoint` 连接 Playwright 浏览器服务。可用本机已登记的唯一名称、管道路径或 WebSocket 地址。直接连接服务端时可重复使用 `--remote-header "Name: value"` 设置握手头。名称在启动时解析，重名时请改用明确的地址。经名称查找只接入本机，不支持向它转发握手头和客户端证书。配置中的 `browser.remoteEndpoint` 可为地址或含 `endpoint`、`headers`、`launchOptions`、`slowMo`、`timeout` 和 `exposeNetwork` 的对象。仅显式地址可授权[转发本地测试服务](#连接-playwright-服务器)。无上下文的服务会为每条连接新建私有默认上下文。已有上下文的服务会暴露共享页面，指定 `--isolated` 时拒绝这类连接。显式工具 `browser_connect` 仍由调用者自行创建上下文。
- `--cdp-endpoint` 可接 Chromium 调试地址、`remote-debugging://chrome` 或 `extension://chrome/Default`。选择 `--browser webkit` 可指定 Web Inspector 地址。用 `--cdp-header "Name: value"` 设置握手头，可重复。对应字段为 `browser.cdpEndpoint`、`browser.cdpHeaders` 和 `browser.cdpTimeout`。命令行替换地址后不会转发配置文件中的握手头。连接已有浏览器不会重置其默认配置，另一个连接可能看到相同页面和存储。
- `--extension` 默认使用 Playwright 扩展。用 `--extension cyberhand` 选择 CyberHand 扩展。用户在浏览器中确认授权。可用 `--background`、`--no-tab-group`、`--session-color` 和 `--profile-dir-name` 设置分组和前后台行为。配合 `--session-name` 使用 `--resume-session` 时，CyberHand 扩展会在控制端断开后将完整保留的分组标为灰色。下次只有一个同名空闲灰色分组时，点击 `Select previous group` 可勾选上次的标签，核对后仍需点击 `Allow`。有多个同名候选时请逐个选择标签。官方扩展自行决定恢复条件，CyberHand 不代替用户批准连接。`--close-tabs-on-disconnect` 会请求在断开时关闭已共享的标签，包括手动选择的标签。默认保留这些标签。
- 调试地址和扩展不支持 `--isolated`。外接浏览器不支持服务级来源过滤。服务端地址、握手头和资料路径只在宿主配置中提供，勿放进模型输入。

新启动的 Chromium 默认保留进程沙箱。CLI 的 `browser open` 与 `mcp --browser` 都接受 `--sandbox` 和 `--no-sandbox`，对应配置文件中的 `browser.launchOptions.chromiumSandbox`。MCP 也读取 `PLAYWRIGHT_MCP_SANDBOX`。只有宿主可以设置，脚本不能通过启动参数关闭沙箱。关闭沙箱会降低系统防护，仅适合已有外层隔离的受控测试环境。启动失败不会自动关闭沙箱重试。该选项不影响 Firefox、WebKit 或已有浏览器。

可对本地启动的浏览器和脚本 HTTP 客户端指定来源规则。例如只允许测试站及本机任意端口，排除一个子域名。

```sh
ch mcp --browser --allowed-origins "https://*.example.org;http://localhost:*" --blocked-origins "https://private.example.org"
```

来源可写完整 HTTP(S) 来源、主机名或主机加端口。省略协议时同时匹配 HTTP 和 HTTPS，省略端口时仅匹配默认端口。`*.` 匹配子域，`:*` 匹配任意端口。禁止规则优先；没有允许列表时，其余来源默认允许。配置文件可用 `network.allowedOrigins` 和 `network.blockedOrigins` 字符串数组。使用来源规则时不接受外部浏览器连接。

这些规则可减少意外访问，不能代替防火墙。浏览器会检查可拦截的页面请求。Firefox 和 WebKit 可能在没有拦截事件的情况下跟随重定向，启用规则时还会通过进程内的私有回环代理核对 HTTP 请求和 HTTPS 隧道的目标。浏览器仍负责 HTTPS 握手和证书验证。指定上游代理或为上下文更换代理时也保留来源规则。Rust HTTP 客户端会逐跳核对重定向。WebSocket、复用连接里的其他流量和浏览器后台流量等不在保证范围内。普通页面路由和 `unroute` 不会移除宿主规则。嵌入应用可通过 `Launch::origin_policy` 和 `ApiRequestContext::with_origin_policy` 设置相同的 `OriginPolicy`。

可以在启动时控制模型收到的信息量。

| 启动选项 | 行为 |
| --- | --- |
| `--codegen python` | 返回可复用的操作片段。可选 `typescript`、`python`、`java`、`csharp`、`none` |
| `--snapshot-mode none` | 关闭操作后的自动快照。默认 `full`，两种模式都可调用 `browser_snapshot` |
| `--snapshot-boxes` | 快照附带视口内 CSS 像素坐标。单次调用可传 `boxes: false` |
| `--image-responses only` | 有图时只返回图片。`omit` 只返回文字，默认 `allow` 同时返回两者。只影响浏览器工具 |
| `--console-level warning` | 读取警告和错误。可选 `debug`、`info`、`warning`、`error`，单次调用的 `level` 优先 |
| `--test-id-attribute data-qa` | 为脚本的 `getByTestId`、生成的定位器和工具里的 `data-testid=值` 指定属性 |
| `--timeout-action 5000 --timeout-navigation 60000` | 设置常规操作和导航的默认超时，单位为毫秒，单次调用的 `timeout` 优先 |
| `--timeout-expect 5000` | 设置 `browser_verify_*` 的共用超时，配置文件写作 `timeouts.expect`。单次 `timeout` 优先，0 表示持续等待直到匹配或取消 |
| `--timeout-settle 100` | 需要观察操作结果时，给页面额外留出指定毫秒数。默认不额外等待 |
| `--redact-url-params code,ticket` | 遮盖文字回复和保存的快照、网络列表、控制台记录中的同名查询与片段参数 |

浏览器 MCP 默认在网络详情、请求头和响应头文件及错误日志中遮盖 `Cookie`、`Set-Cookie`、`Authorization` 和 `Proxy-Authorization`。宿主在受信任的调试环境中可用 `--show-sensitive-headers` 或配置 `showSensitiveHeaders: true` 查看原始头。URL 参数名忽略大小写。

用 `--secrets ./samples.env` 为受信任的测试页面配置输入别名。也可在配置的 `secrets` 对象中指定字符串值。同名时文件中的值优先，空值跳过。文件限 64 KiB，合计最多 128 项，不展开环境变量。

例如在文件中写 `DISPLAY_NAME="Alex Example"`，调用 `browser_type` 时传 `text: "DISPLAY_NAME"`。整项匹配时才替换，`browser_fill_form` 中的文本框和滑块同样适用。复选框、选项、定位器、脚本和网址不会展开别名。生成的代码按别名引用回放环境中的变量。工具的文字结果、快照和控制台文件中匹配的原文会显示为 `<secret>DISPLAY_NAME</secret>`。

遮盖只能减少意外显示。页面和脚本能读取实际输入及原始 URL，经过编码或拆分的内容、截图、下载、HAR、追踪、登录态等文件可能包含原始数据。仅对可信客户端和目标页面启用输入别名，并把配置文件放在可操作工作区以外。

可见文本和角色校验会查找当前标签的主文档和各层 iframe。列表校验 `browser_verify_list_visible` 等待指定容器中的各项文字可见，允许有其他项，顺序不限。表单校验 `browser_verify_value` 等待值或勾选状态匹配，失败时不会回显表单值。

打开代码生成时，导航、点击、填写、选择、等待、断言等工具可在文字回复里返回 `code` 和 `codeLanguage`。例如 `--codegen python` 会把按钮引用转成 `page.get_by_role("button", name="Submit").click()`。启动参数优先于 `PLAYWRIGHT_MCP_CODEGEN` 和 `PW_LANG_NAME`，默认使用 TypeScript。选择 `none` 可跳过额外的定位和生成步骤。只返回图片时没有代码。无法生成稳定定位器或没有可用片段时，仍返回操作本身的结果。

片段用于已有 `page` 的测试。Python 使用同步接口，使用断言时需引入对应语言的断言库。自定义测试属性也应在回放环境配置。识别为密码、验证码等的字段用 `CYBERHAND_INPUT_1` 等环境变量占位，数字对应表单内从 1 开始的字段顺序。带登录信息或敏感参数的地址可能用 `CYBERHAND_URL` 代替。这些是回放时要提供的输入，服务不会替模型读取这些环境变量。会话日志跳过生成的代码。普通文本、页面内容和脚本仍可能含有隐私数据，分享前请检查。

如果宿主希望自动保留截图、PDF、视频、追踪和下载，可指定独立的输出目录。

```sh
ch mcp --browser --browser-root ./workspace --output-dir ./workspace/output --file-paths relative --output-max-size 104857600
```

- `--output-dir` 允许宿主自动命名和保存文件。它不授予脚本读取文件的权限。显式文件名仍由 `--browser-root` 限定。相对路径以工作区为准，外部目录仍显示绝对路径。可用 `--file-paths absolute` 显示完整路径。
- `--output-max-size` 按每个对话的自动文件总字节数回收较早文件。单个超限文件会保留到下一次成功写入。仅跟踪本次服务的自动文件，跳过已修改的文件、显式命名的文件和会话日志。
- 工具在当前标签上发现下载后，会把已完成的内容另存为随机命名的 `.bin`，回复里的 `savedDownloads` 包含下载 ID 和保存路径。较慢的下载可在下一次调用时收取，或使用 `browser_download` 等待完成。外接原生浏览器不会自动导出。
- `--save-session` 为每个对话单独创建 `session-…/session.md`，向标准错误报告目录。日志可能包含敏感网页内容，只在受信任的目录启用。只指定日志或配额时，默认输出到 CyberHand 数据目录下的 `browser/mcp-output`。

需要本机 HTTP 客户端时，在 `ch mcp --browser` 或 `ch run-test-mcp-server` 后加 `--port 0` 自动分配端口，也可指定端口和回环地址 `--host 127.0.0.1`。启动时的一行 JSON 包含 Streamable HTTP 的 `url` 和旧客户端的 `sse` 地址。地址包含私有随机路径，请只交给受信任的客户端。HTTP 不开放桌面工具。

浏览器服务的配置字段为 `server.port`、`server.host` 和 `server.allowedHosts`。默认仅监听回环地址。显式设置其他监听地址会让网络上的客户端有机会连接，服务本身传输明文。远程使用时建议保留回环监听，在前面配置认证和 TLS。测试 MCP 仅支持回环监听。

`--allowed-hosts localhost,preview.example.org:8080` 指定允许的 HTTP Host。省略端口的名称接受该名称本身及实际监听端口。指定名单会替换默认的回环地址、监听地址和主机名，使用反向代理时应保留需要的本地地址。指定 `*` 会关闭主机名限制。携带 Origin 的请求仍须和实际 HTTP Host 同源。Host 检查不能代替客户端认证。

每次初始化分配独立的 MCP 会话。HTTP 后续请求带上响应的 `Mcp-Session-Id`。发 DELETE 可关闭该会话，空闲 30 分钟也会回收。旧版 SSE 订阅断开时回收。会话之间可用相同的浏览器名和线程名。按 Ctrl+C 或把私有地址末尾的 `/mcp` 替换成 `/close` 后发送 POST，可停止整个服务并释放临时资源。

首次导航可以自动启动浏览器。`browser_sessions` 列出当前对话的浏览器，`browser_tabs` 列出或切换标签，`browser_snapshot` 返回页面结构。跨对话共享同一服务的宿主应在 MCP 请求的 `_meta` 里传不同的 `threadId` 或 `conversationId`。没有可区分的标识时，用独立的 stdio 服务。脚本和工具参数都不能指定其他对话的控制者。

服务默认不开放本地文件传输。`--browser-root` 必须指向已存在的目录，用于上传、读取脚本和保存文件。`browser_run_code_unsafe` 使用内置解释器，授权它就意味着允许脚本操作真实网页。

已开放文件访问且客户端声明支持工作区时，服务在首次浏览器调用期间发送一次 `roots/list`。使用第一个符合授权范围的本地目录作为该连接的工作区，其他连接不受影响。工作区模式下所有文件操作限定在选中的目录内。未收到可用目录、等待超过 5 秒或 HTTP 客户端只接受 JSON 响应时，保留宿主目录。用 `--ignore-roots` 或 `ignoreRoots: true` 跳过协商。客户端不能通过工作区设置开启文件访问或改动初始化模块和自动输出的位置。

只有当客户端和脚本都可信时，才可用 `--allow-unrestricted-file-access` 或配置项 `allowUnrestrictedFileAccess` 允许读取工作区外的文件、创建输出文件并在本地启动的浏览器内打开 `file:` 地址。相对路径默认从服务的工作目录解析。显式指定 `--browser-root` 时忽略环境和文件中的全盘授权，命令行不能同时给出两项。

单独使用 CLI 时，可以在 `ch browser open` 加 `--allow-file-navigation` 打开本机文件页面。Rust 应用使用 `Launch::allow_file_navigation`。该授权仅用于本次启动的浏览器，不改变脚本上传或保存文件的范围。外接、远程浏览器不接受这项授权。

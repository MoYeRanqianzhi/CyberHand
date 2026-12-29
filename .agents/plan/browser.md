# 浏览器自动化和测试

2026-12-27，用户明确要求以 Playwright 为下限并扩展能力。先实现并验证功能，性能影响使用时就地处理，最后深入优化。通用 `run`、Harness PTC 和动态工作流已经在主分支，不能据此判定浏览器功能完成。

## 验收基线

按 microsoft/playwright@e37c015 的 `docs/src/api`、测试指南和 `packages/extension/design.md`，microsoft/playwright-cli@e21cc1f 的命令及 microsoft/playwright-mcp@1c98b42 的工具核对。参考项目位于本机浏览器工作树下的 `.ref`。只核对契约和行为。使用 Rust 直接实现浏览器协议，目标浏览器由使用者提供。脚本解释器不获得文件、进程、网络句柄。不得把页面数据当成宿主指令。

- 生命周期。启动、接入、断开、临时及持久配置、命名会话、隔离上下文、多标签、弹窗、框架、worker、下载、停止、崩溃恢复。分别验证 Chromium、Firefox、WebKit。
- 交互。角色、文本、CSS、XPath、标签、测试 ID、组合定位器、严格匹配、自动等待、键鼠触摸、表单、拖放、上传、对话框、页面求值、句柄、绑定和事件。核对跨源框架、开放阴影树、失效引用和覆盖遮挡。
- 状态与网络。权限、设备、媒体、地理、语言、时钟、存储、请求、路由、HAR、认证、离线、WebSocket、WebMCP、API 请求与上下文。
- 观察。快照、查找、截图、PDF、日志、源码覆盖率、录制回放、追踪、视频、人工审阅与调试。增加按范围的引用快照差异、与桌面和子代理工作流组合。
- 入口。进程内 Rust、CLI、脚本、Harness、显式启用的 MCP 浏览器工具。逐项比对命令、参数、输出、权限和取消。默认只读桌面 MCP 保持原权限。
- 测试。断言、等待、夹具、项目、并行、重试、筛选、分片、报告和调试。跨平台真浏览器用隔离资料和本地测试站点，另验空 PATH、动态导入、嵌入和 Release 性能。

## 进度

主分支已接入 Chromium 原生 CDP、两种扩展、Firefox Juggler 和 WebKit 检查器管道。控制者、实例 UUID、会话、上下文、标签和初始登录态各自独立。复用预设时不能隐式共享运行数据。桌面浮窗仍为单实例，浏览器控制者可并行运行。见[浏览器指南](../../docs/browser.md)。

现有入口覆盖启动、设备预设、定位、输入、存储、下载、框架、专用 Worker、页面回调、HTTP 和 WebSocket 路由、API 请求、代理、HAR、录制回放、分段和实时追踪、断点、审阅与批注。三引擎可录制上下文视频和实时帧。Chromium 和 Firefox 支持 WebMCP 工具调用，Chromium 另有工具更新通知、虚拟认证器、CDP 会话和 JS/CSS 覆盖率。跨导航保留样式表时，需要在旧渲染器消失前收集实际使用的规则。跨进程导航可能丢失脚本执行次数。

测试入口见 `tests/browser_test.py`。Linux 隔离 Xvfb 的 Release 三引擎运行器、MCP 已通过早期基线。Windows 上 `e02f247` 至 `4fdf89b` 已验证 JS/TS 相对模块、夹具和钩子、重试隔离、源位置映射、五种快照更新模式、路径模板和内联补丁。用空 PATH 运行测试程序，验收补丁时另用 Git。全局准备回调由原解释器挂起保留。内联 ARIA 字符串更新要在异步读页面前固定原始调用位置，读完后调用栈可能已经丢失。

`c624d8a` 至 `a0317e9` 实现 Rust Playwright 通道服务器及 CLI、脚本、Harness、MCP 入口。每个连接拥有独立的对象表、上下文和输入，绑定共享范围以原生上下文 ID 为准。Windows 使用官方 JS 客户端作为对端实测了三引擎独立连接及管道、WebSocket 共享、API 请求。测试入口为 `crates/computer-use/tests/browser_server.rs`。Windows WebKit 偶发首次可信鼠标移动回执超过四秒，后续按下和释放耗时很短，原因待查。互通测试单独使用较长的默认超时，并单测显式短超时和可信点击次数。

三引擎已验证时钟、初始脚本、动态绑定、下载流、跨源焦点、用户标识、媒体、离线、触摸和弹窗继承。Firefox 和 WebKit 使用子通道处理专用 Worker。外层送达确认不能当成内层求值结果。已在 Windows 验证同页面对象归属、跨标签拒绝传递、导航回收、控制台、WebSocket 和终止时取消未返回的求值。测试浏览器路径见 `CH_TEST_FIREFOX`、`CH_TEST_WEBKIT`。首次启动 Firefox 偶尔完全没有内容事件，`b02f1ef` 只在私有空白窗口未交付时尝试重启一次，根因未定。

Windows 上用临时 Chrome for Testing 159 和本地页面运行了 `crates/computer-use/tests/browser.rs`、`browser::extension::tests`、`tests/browser.py`、`tests/browser_mcp.py`、`tests/browser_review.py`、`browser::host::tests` 和 `tests/agent.rs` 的浏览器用例。用 `CH_TEST_BROWSER` 指定测试浏览器，`CH_TEST_PLAYWRIGHT_EXTENSION` 指定官方扩展目录。MCP 调试构建曾在启动和 HTTP 请求路径栈溢出，改动异步边界后须重跑。普通命令在同一对话排队，测试暂停时先发送恢复或取消，再等普通命令返回。

Linux 隔离 Xvfb 上的 Release CLI、MCP、审阅、`tests/harness.py` 已通过截至 `a82124c` 的浏览器用例，包含浮窗真实键盘单步、远程恢复、审阅窗口、实例停止和 4096 次脚本调用。在私有用户命名空间装载测试依赖后，运行功能测试前要丢弃临时 capabilities，否则不可读附件用例失真。普通测试不接触现有浏览器资料和用户桌面。

`f2d9e31` 至 `dbf8108` 已验证官方 JS 客户端连接 CyberHand 的导航、重定向、求值绑定、HTTP 和 WebSocket 路由。两个共享连接可以分别管理不同的 WebSocket，断开其一不影响另一连接。用 `crates/computer-use/tests/browser_server.rs` 运行三引擎互通测试。

`ffd02b2` 至 `0a24164` 反向接入官方服务端和 CyberHand 服务端，使用 `crates/computer-use/tests/browser_client.rs`。Windows 三引擎验证了独立上下文、输入取消、真实 HTTP 响应和事件顺序、嵌套框架、句柄、快照差异和跨页面失效。脚本和 CLI 入口的实测见 `tests/browser.py` 中的 `check_clients`，Harness 的双宿主停止隔离在 `src/browser/host.rs`。命名预设的 `wsEndpoint`、`wsHeaders` 只能由宿主授权。同次运行发布的临时地址还需校验所属控制者和运行 ID。

Windows 三引擎已经验证了 Playwright 通道服务端的录制、单步调试和连接隔离，双向 Chromium CDP、性能追踪和 JS/CSS 覆盖率也已接入。客户端按上下文订阅输入，按标签和运行管理录制，远程首次创建命名上下文继承预设。官方服务端不提供填充值敏感标志，回放须传入所有未标记的文本。见 `tests/browser.py` 的 `check_channel_inputs` 和 `crates/computer-use/tests/browser_server.rs`。

Windows `4608da8` 至 `34bc58b` 补了控制台辅助、私有录制面板、远端调试、原始响应头、重定向、HAR 导航、请求日志、上下文复用、句柄读取和下载流。HAR 重定向和复用在三引擎的原生、CyberHand 服务端、官方服务端共九种组合验证过。官方服务端的复用槽可能属于整个浏览器，客户端只在明确声明按连接隔离的端点申请复用，否则分配私有上下文。

`4a79adb` 增加按连接选择独立请求的 `browser.request.newContext()`。对照版本的官方浏览器服务端设置了 `denyLaunch`，禁止 `Playwright.newRequest`。保留拒绝结果，不能改成本机请求。全局 `request.newContext()` 始终使用本机。两种服务端在 Windows 的 Chromium 上核对过，见 `tests/browser.py` 的 `check_independent_requests`。远程句柄不得延长宿主连接生命。

Windows 上 `d50adad` 至 `5dbe294` 核对三引擎两种服务端的定位器断言、内存截图差异、TS 路径别名、Git 改动筛选、分片和项目依赖。WebKit 初次截图在这台 Windows 机器上曾耗时 2.77 至 4.91 秒，仍需区分启动和重复调用。Git 比较走静态链接的 libgit2，无需外置 Git。

`1d0f935` 至 `c2567cd` 完成直接 CLI 的绑定查找、搜索结果上下文、扩展断开、受控实例和托管资料清理、指南和浏览器安装。Windows 空 PATH 已核对两种扩展、本地 ZIP 安装的三个引擎、目录边界、资料锁和清理预览。`f58c028` 将 Windows 资料锁移出待改名的目录，修复了删除时的拒绝访问。Windows 在一次性资料下已实测按控制者强停并清理唯一临时实例，另一个控制者的清理预览为空。联网下载和 APT 安装仍未实测。Linux Debian 13 隔离环境的 Release 构建和依赖预览通过。普通运行不隐式安装浏览器。

`564ecb6` 和 `e18d7f8` 增加报告器配置、JSON 套件、JUnit 附件、GitHub 批注和双向 blob 分片合并。在 Windows 上用 Playwright 1.67.0-alpha-2026-12-17 读取 CyberHand 两片，并反向读取官方生成的 ZIP，检查了计数、嵌套步骤和附件内容。合并不会加载归档中的脚本或打开其声明的本地路径。自动回归在 `tests/browser_test.py`。

主分支已发布的 `v0.1.0-alpha.15` 指向 `404108f`。之后的提交需单独核对发布状态。不能将本地已验证的能力视为已发布。

`33de55a` 至 `b8c9b37` 接入隔离报告器、显式授权的 webServer、环境变量、Perfetto、Istanbul 分段和合并、LCOV、HTML 及提前关闭上下文时的追踪。Windows 已用空 PATH 和真实三引擎验证插桩计数，服务复用、启动和回调见 `tests/browser_test.py`。Unix 优雅停止还需单独核验。

`cb88b06` 至 `90843d4` 完成离线追踪命令、输入前的快照和命中位置、私有 HTML 报告、离线 DOM 查询、交互时间线及实时切包。Windows 上用官方和自有 ZIP 验证操作三个阶段、源码、响应正文、附件和过期链接。查看器仅使用回环地址，动态页面副本禁用脚本和对外请求。

`15c6a58` 至 `b6676af` 增加交互测试界面、监视导入图、停止和每个用例的调试通道。Windows Chromium 和 Debian 13 Xvfb Release 的运行器回归已通过。Linux 隔离桌面截图确认检查器跟随单步切换到原 TypeScript 文件第 5 行并显示预期页面。Windows 实测两个连续用例在同一浏览器上使用不同的短期名称，另一控制者、旧名称和旧暂停 ID 均被拒绝。暂停中关闭原标签会使该操作报错，独立终端可以检查、单步和继续。

`5550b6e` 统一在隔离世界读取实时表单、开放阴影树、构造样式表和子框架归属。Windows 三引擎录制并用 Chromium 查询，已核对两层阴影树、选择框、文本域、勾选和两个同网址子框架。Chrome for Testing 159 在启动的 about:blank 上直接写入带 sandbox 的 srcdoc 曾发生断连。离线回放先导航到空 data 文档，仍保留内容策略和沙箱。普通 setContent 不得擅自改动网页来源。

`34f4e3d` 至 `55e073c` 实现独立测试 MCP、回环 HTTP 和 SSE、项目测试代理和技能初始化。Windows 空 PATH 已核对生成代码、保留失败现场、恢复清理、取消和跨会话拒绝。两条 HTTP 连接使用相同控制者和浏览器名各自操作页面，断开一条后另一条仍可用。七种客户端各生成两次，原有定制配置均保留。Debian 13 Xvfb Release 的 `tests/browser_mcp.py` 已通过。测试 MCP 在清理前持有运行中的测试，恢复操作需要使用原始测试身份。Windows 调试构建默认栈较小，新增异步路径要注意请求和调试嵌套。

`32a4070` 至 `423010c` 实现按来源隔离的双向 TLS、HTTP/2、有限额的数据传输和解压、FormData、文件与内存上传。Windows 三引擎用本地私有 CA 核对过页面和独立请求，HTTP/2 验证了复用连接和重复响应头。WebKit 页面 POST 有过一次没有提供 Cookie 的情况，不自行补入。WebSocket 不走客户端证书路径。Debian 13 隔离环境已验证到 `378a687` 的 Release 构建和 Chromium 运行器。

`b111379` 和 `c0876b3` 将脚本取消信号接到 Rust 的在途请求，HAR 按发起顺序记录并发请求，包括取消的失败项。Windows 用本地服务端观察了超时、主动中止、关闭上下文与后续请求。在单次请求等待时不能持有 Cookie 锁。服务端未收到任何响应时也要让独立和共享请求的停止生效。

`9f3878e` 至 `4243838` 在三个引擎检查了 Service Worker 注册策略。Chromium 只让根连接附加上下文 Worker，页面重复附加会导致网络事件重复和提前回收。Windows 用原生协议和两种服务端验证了事件身份、控制台、WebSocket、无页面求值、HTTP 请求和路由归属、关闭等待，官方客户端反向连接也已通过。见 `tests/browser.py` 的 `check_workers` 与 `crates/computer-use/tests/browser_server.cjs`。默认资料可能存在浏览器自带的扩展 Worker，按脚本 URL 查找目标。

`bfa0bfc` 和 `55a6530` 增加外接 WebKit 检查器和宿主授权的启动设置。Windows 真实 WebKit 渲染器加页面消息中继已验证同源发现、直连范围、子框架、输入、回调、路由和截图，尚未连接 iOS 真机。外接页面只能使用主世界和合成输入，`data:` 经不透明来源的 Blob 加载，详见浏览器指南。空 PATH 验证了 Firefox UA 与 WebKit 的 Tab 导航设置。

`c063d3f` 和 `8f26ddf` 给本地与远端输入加上脚本身份，接管先中断手势再交付人工输入。Windows 下 `tests/browser_review.py` 用真实页面事件验证长按和延迟双击中止、脚本间隔离、旧预览拒绝、直接 CLI 键盘与手动接管。对三款浏览器逐一比较了 73 组按键的 DOM 事件与文本。除原有扩展 `Esc` 和 `F24` 外均与固定 JS 对端一致，代表性用例见 `tests/browser.py` 的 `check_keyboard`。WebKit 修饰键的位序和左右位置与 CDP 不同。Juggler 收到与键名不同的非空文本会发出输入法事件，Enter 不传回车文本。

`8dd5b23` 增加浏览器 MCP 的快照、图片、超时、测试属性、URL 参数遮盖和控制台选项。Windows 下 `tests/browser_mcp.py` 验证直接与远程连接。固定 MCP README 的 72 个浏览器工具和 158 个参数名在 114 个工具的声明里都能找到，尚需继续核对具体行为和启动配置。

`62eaf09` 和 `6902de9` 增加 MCP 的自动输出、对话日志和多语言代码生成。Windows 临时目录实测配额只回收本对话未改动的自动文件。操作前归一化定位器，密码等用占位输入，日志移除返回代码。已用内置 run 回放 TypeScript、Python 编译语法、Playwright 1.60 Java 和 .NET 绑定分别编译 23 个片段，.NET 10 编译器报告 System.Text.Json 版本统一警告。Java 和 C# 没有实跑。

`75eab80` 和 `3e1f8e7` 让原生和远端都支持整表填写、提交、文字等待，补齐 MCP 的启动、资料、状态、初始化脚本和 JSONC 默认值。Windows Chrome for Testing 用空 PATH 检查过同名对话、独立的初始存储、脚本时序、持久资料互斥，以及 1.2 秒空闲回收后重新启动。

`b3fe951` 在本地启动的浏览器和 Rust API 请求增加来源规则。Windows 三引擎检查了页面直访和 fetch、脚本请求及跨源 302。Chromium 和 Rust 请求客户端拦住了 302 目标，Firefox 和 WebKit 的页面请求会到达跳转地址，符合固定 MCP 版本的重定向例外。不要将来源规则宣传为网络隔离。启用该规则时暂时拒绝外部浏览器。

`3849603` 至 `155a33f` 让 MCP 目录和调用共用能力分组，宿主可指定外接浏览器、禁用 WebMCP、配置 HTTP 地址和 Host 别名。Windows 上用独立的临时 Chrome for Testing 检查了官方和 CyberHand 扩展、自有扩展的同名分组恢复与再次批准。回环 HTTP 检查了 Host、端口及 Origin，未实际向局域网开放。外部服务没有现成上下文时自动创建私有上下文，已有共享页面时拒绝隔离连接。

`c117a31` 和 `3e8a21c` 加入逐标签的 JS/TS 模块初始化、路由和方法替换。初始化不会改变所有 Rust 操作。外部弹窗在首次使用时执行模块。Windows 调试构建的整表填写曾因递归调用页面分发器溢出栈。改为在单次输入序列中逐项调用后，原生和远端回归都已通过。

`569481e`、`89a76f3` 和 `08023a3` 加入 MCP 输入别名、网络头遮盖、INI 和环境设置。Windows 空 PATH 验证过合成表单值、错误、代码和文字文件，命令行覆盖环境、环境覆盖文件。只有命令行显式给出 `mcp --browser` 才解释 Playwright MCP 变量。遮盖限原文，不保证截图、变形文本、脚本和目标网页的机密性。

`a639664` 和 `8ef8c7c` 分别支持本机浏览器登记和显式共享默认上下文。用临时 `PWTEST_SERVER_REGISTRY` 做过双向检查，Playwright 1.67.0-alpha-2026-12-26 MCP 按名称接入 CyberHand，CyberHand 也能接入该版本浏览器发布的管道。读登记时不采信库路径和启动参数，写登记时由对端加载自己的 playwright-core。两个 HTTP 会话已验证共享存储、独立选中标签、私有命名会话、过期标签拒绝输入和最后退出回收。测试须隔离登记目录、浏览器环境变量及资料目录。

`b1c748e` 至 `28fd268` 补充 MCP 的宿主文件范围、客户端工作区协商和 Chromium 沙箱设置。Windows 临时工作区核对过含空格路径、越界与覆盖拒绝、stdio 和 HTTP 的 roots 回复、根目录优先级，两个空白实例的命令行符合显式沙箱设置。文件授权不等于允许本地导航。

`b855829` 允许三个引擎与 Rust 请求按精确 HTTPS 来源指定测试 CA，保留证书和主机名检查。Windows 本机私有 CA 的页面和 API 请求通过。全局 `ignoreHTTPSErrors` 仍未支持。

`d6a0261` 至 `c8de68f` 统一了组合定位器的解析和旧式字符串查询、可见性、扩展 CSS、即时文本、布局和开放阴影树的匹配。Windows Chromium 用原生、CyberHand 和官方服务端检查了 `tests/browser.py` 的注册引擎与代表性组合查询。相同页面上另用固定官方客户端核对排序和作用域。旧式 `text:light` 在官方 1.67.0-alpha-2026-12-26 中命中后会报错，本地仍支持。该版本将 `_react`、`_vue` 同样列为停用选择器，见 `packages/injected/src/injectedScript.ts`。

`77a5e16` 至 `1913e96` 接入授权的测试服务端、上下文复用、手动创建浏览器对象的项目默认值、命名锁和互斥测试、三种重试调度和条件重试。Windows 上用临时浏览器和 `tests/browser_test.py` 核对了 HAR、并发排队、串行重试边界和报告回放。遇到失败要按该次结果重新计算重试上限。

`884c11c` 至 `3b23ebd` 调整了隐式角色、可见性、可访问名称和描述、标签、阴影树、插槽、原始 role 选择器和 AI 快照。Windows Chromium 用固定对端比对角色、文本和属性运算。不要把嵌套密码控件的值拼入父元素名称。AI 快照有意保留可独立操作的行内目标及 aria-hidden 边界。busy 和 current 为扩展条件，使用官方服务端时通过 CSS 交集限制范围。

`58bbcdc` 至 `0ba3749` 增加运行标签、直接选择的项目、测试参数、分项目产物保留、慢文件统计和 Git 信息采集。Windows 空 PATH 验证了项目选择、旧文件保留、重试产物及分片归档。Git 元数据须由宿主用 `--allow-git-info` 授权，CI 信息只用指定的环境变量和工作区内的事件文件，不拉取缺少的提交。

`96eff4f` 至 `25b8f79` 补充预构建模块、JSON、动态导入和 CommonJS。Windows Chromium 运行器回归通过。依赖在收集时固定，动态导入在解释器内延迟执行。同步 require 的静态依赖不能有顶层 await。Psychoscript 0.10.3 拒绝对象赋值形成的环，测试函数的自引用属性通过 getter 暴露。

`90be158` 至 `d1a6314` 增加展示页 mount、软断言即时错误、失败定位器快照与 Markdown 附件。Windows 三引擎用真实页面检查了组件状态、回调、更新和卸载，失败后替换页面，错误里仍保留原定位器文字。错误堆栈不能授权新的文件读取，源码来自本次加载的模块。三种产物保留策略下均验证了附件归档。

`fcf72f7` 和 `4922fb2` 接入逐连接授权的 exposeNetwork，以及报告器的步骤参数、副标题、装箱错误和源码片段。Windows 上与固定官方客户端做过三引擎转发检查，另核对 CLI、Chromium MCP 及实时报告与 blob 回放。

`bdfe067` 增加 Electron 主进程和渲染进程控制。Windows Electron 42.11.16 用临时应用验证了双窗口、输入、主进程句柄、隔离、权限和退出。两条检查器连接分开管理，避免跨进程复用句柄。

`26469f8` 至 `1eb985d` 增加 Rust ADB、Android 应用与原生输入、WebView、Chrome 以及双向 Playwright 设备连接。Windows 上的临时 Android 37.2 模拟器用空 PATH 验证安装、原生填表和点击、读取、WebView 操作及截图。app_process 未准备主线程 Looper 时 Android 无障碍回调会崩溃，独立阻塞流必须在另一线程处理。模拟 ADB 配合 Chromium 分别验证两个方向的官方互通及自有对接，含两套上下文、关闭、重连和二进制流。模拟器和独立 ADB 服务已经回收。真实 Android Chrome 启动和真机未验证。

`d56f7c8` 至 `56b1ba0` 接入自定义 Chromium 和 WebKit 传输、浏览器启动参数与环境、六个预览通道和远端启动选项。Windows 空 PATH 的 Chromium 自定义传输验证了并发求值、截图和关闭，WebKit 自定义传输只检查关闭。固定官方服务器验证了启动选项和权限边界。

`365d496` 至 `2ccc79a` 增加 `launch-server`、`run-server`、扩展服务、检查连接和默认模式的网络转发。`54a1e2a` 增加扩展调试通道。Windows 上固定官方 JS 客户端验证双连接隔离、断开回收、进程复用、检查重连及页面与请求转发。以调试协议连接同一服务检查了 Chromium 的预览接管、元素选择、计数、iframe 和 ARIA 高亮、自定义测试 ID、自动断言和暂停恢复。未验证所有定位器语言、调试关闭命令或其他引擎的调试行为。

`07034a3` 至 `461adb0` 和 `59370f8` 增加本机 `run-driver`。Windows 空 PATH 用固定官方 JS SDK 验证启动、持久上下文、207 项设备描述、独立请求、HAR、追踪、JsonPipe 嵌套连接、转发、文件及目录上传、下载和录像保存。SDK 的活动请求与追踪写锁必须在同一个可并发调度的队列运行。已实测未完成的 HTTP 请求可以和停止 HAR 一起结束。只有本地驱动父进程可指定文件和程序，不能把它暴露成网络服务。

自 `e94fc67` 和 `d0df0d5` 起，本机驱动向官方 SDK 提供 Electron 和 Android。Windows 隐藏窗口实测 Electron 42.11.16，设备授权和 WebView 变动用模拟 ADB。自 `164d4f4` 至 `1d05f85` 增加浏览器和上下文日志、退出信号策略、绑定及解除绑定、Chromium 通道名、远程调试与两种扩展地址。验证了共享浏览器断开后保留，以及模拟 CDP 下 WebView 的接入超时与主环境恢复。未直接发送系统信号。

`5293d7b`、`52dd74e` 和 `1c89cfc` 提供 `test-server` 和 `clear-cache`。Windows 上检查了私有连接、Host 与 Origin、选例、报告和附件、全局钩子、暂停停止及文件监视。Debian 13.5 的 Rust 1.99.1 已编译检查。尚未与实际 IDE 端到端联调。`2392726`、`e6066f3`、`fd10235` 补充多语言定位器表示、匹配器诊断、JSON 和分片报告。

`bd52c99` 至 `a6a480f` 增加顶层截图、PDF、打开、代码生成及安装管理。Windows 空 PATH 的 Chromium 实测截图、HAR、状态、录制及脚本和测试两种回放。安装用临时 ZIP 核对摘要、版本列举、双代次、无关目录及占用冲突，卸载只执行预览。安装凭据仅对当前 CyberHand 数据目录有效。

`ab0ec7b` 至 `c2cb0cf` 补齐等待信号与超时、事件顺序、导航回调、URL glob、URLPattern 和条件路由计数。Windows Chromium 上核对五种对象取消等待后重载、片段导航、命名捕获、撤销路由和跨页限次。`617bf1c` 的控制台对象参数通过 Chromium 原生、本机驱动对官方 JS 客户端、脚本对官方服务三条路径。官方服务可能为事件和历史复用同一个对象，释放脚本借用的句柄不能处置该远端对象。Chromium、Firefox、WebKit 均已实测控制台参数的属性枚举、元素句柄、点击和页面文本变更。

记录器与回放从 `cb5dd51` 起共用选择器语义，Windows Chromium 已核对相邻的 Save 和 Save as 按钮，以及最后一页关闭后的状态保存。`a9b7f2e` 增加本机 SDK 图标设置及仅供进程启动者的测试控制，实测图标调用，未实测强停。`58cfde2` 验证了 Worker 退出、页面和上下文关闭原因以及异步谓词挂起时结束等待。固定 Playwright 版本在 `packages/playwright-core/src/client/page.ts` 的 `close` 中优先关闭自有上下文，只有显式上下文创建的页面才走 `runBeforeUnload`。`54fe98a` 统一了通道版本和镜像标记，已验证标记生成、替换和拒绝覆盖。

2026-12-29，`a9b7f2e` 的 Windows 和 Debian WSL Release CLI 分别为 74,450,944 和 63,009,360 字节，空 PATH 运行，动态导入仅系统库。Ryzen 9 9950X、Chrome for Testing 159.0.8154.112、无头默认视口、回环页面，Linux 使用非 root 私有用户命名空间和 1024×768 Xvfb。新复制程序第一次执行 `return 6*7` 分别用 2898.782 和 18.56 ms，Windows 首次耗时原因未定。重复执行 6 次中位数/P95 为 67.842/69.499 和 14.714/17.584 ms，Windows 重复值来自同一构建的原路径。脚本内启动至导航 665 和 327 ms，点击后读文本 24 次中位数/P95 为 2/3 和 3/4 ms。空闲 1.75 秒时仅采样 run 进程，RSS 为 17.68 和 21.05 MiB，CPU 时间增量均为 0 ms。独立 Rust 嵌入程序两端通过。后续到 `54fe98a` 做过 Windows Clippy 和 Linux Release 编译检查，不能用前一版实测代表后续版本。

从 `ff3732f` 到 `7948cfa` 补充文档内的脚本和样式标签、跨导航谓词等待、异步事件过滤、元素句柄、阴影树内容、点击与按键触发导航、超时继承、子框架加载状态和无返回值操作。脚本在本机及两种通道对端运行时，命令完成和返回值需分别核对。

`fbcdb13` 至 `eb0faec` 在 Windows 三引擎检查过原生滚动、已勾选控件、键盘修饰键切换与恢复、禁用自动滚动、行内元素、指定位置及跨框架遮挡。Windows 无头 WebKit 即使页面可见也可能不触发动画帧，布局等待必须有界并撤销没触发的回调。Windows 调试构建在 MCP 的嵌套框架和手势路径曾发生栈溢出，用 `Box::pin` 隔开体积大的子任务。已验证 TypeScript 生成回放及官方 SDK 连接本机 Chromium。

`202a86d` 和 `409a698` 在 Windows 三引擎实测片段跳转、Referer 冲突及并发导航替换。Chromium 的本机、官方客户端连本机服务和本机脚本连官方服务均已检查拒绝连接时的失败传播及连续历史更新。匹配旧事件用事件自己的 URL，不能读已变更的当前 URL。

`1d71e06` 的测试服务器允许启动者固定项目内一个序列化器。空 PATH 的 Windows 调试构建实际运行过 v2 模块，核对了授权拒绝、文件列表、预处理筛选、全局钩子、步骤、标准输出和切回内置格式。编辑器传入的名字只作匹配，不参与模块解析。

`398f5ac` 和 `ba0938f` 在 Windows 三引擎检查了仍连接的 EventSource、子框架延迟请求、加载里程碑和新的空闲等待。固定官方服务连接也检查了后两种等待。`a57c105` 的隔离世界写入已在三引擎检查主页面覆盖 document 方法、子框架写入和图片加载。以上版本仅做了相关调试构建检查，之前的 Release 数据不代表这些改动。

从 `25772a7` 到 `2b422a7`，跨框架输入、截图、遮罩和无障碍边界使用框架实际投影，覆盖旋转和透视。录制面板支持多语言程序、回放配置、选取断言、画布坐标、快捷键和多标签录制。导航动作与点击副作用按页面区分。ARIA 快照可用于定位，MCP 可跨框架等待可见内容。

`7f68b76` 至 `8cb2379` 为报告增加独立筛选、重试信息、步骤、附件、HTML 分组搜索和追踪入口，支持导出用例清单。Windows 调试构建核对了正常通过、重试后通过和持续失败的报告，Chromium 验证 HTML 操作与打开追踪。

`c6b1c5f` 提供 `--run-agents=none|missing|all`、`--agent-model` 和 `page.perform`。在固定版本只找到命令声明和文档，因此按公开用法自行定义了受限动作和源码补丁。Windows Chromium 与回环模型检查了生成、更新和离线回放，未评估真实模型效果。`6dbb417` 扩充软断言、非对称匹配器和 Promise 断言，已核对异步轮询超时及取消。

`c04596a` 和 `82ca4cb` 补齐跨标签事件、延迟弹窗句柄、上下文关闭时的页面等待、空闲监听及页面列表同步。Windows Chromium 已核对脚本与工作流。

从 `bdf560c` 到 `c5a5157` 及 `8fa1054`，独立夹具和钩子按作用域计时，收集时检查依赖图。全套件钩子隔离测试夹具并继承工作进程级条件。Windows 验证了准备失败、跳过同套件、继续独立套件和准备超时。从 `54b50b5` 起，异步用例和 beforeEach 到期后先撤销过期操作，用原有夹具运行 afterEach、释放和 afterAll。全局停止、同步阻塞、独立计时夹具和清理再次超时仍可直接终止解释器。

`e202673` 在上下文中直接录制多页操作并导出程序。Windows 临时 Chromium 在空 PATH 下验证了父页与弹窗、并行单页录制、敏感输入替换和事件，另用 CyberHand 服务端验证了跨框架、多页及关页。未用官方服务端核对这一入口。

`102b9f3` 为设有来源规则的 Firefox 和 WebKit 增加回环转发层。Windows 两引擎通过了放行页面与拒绝跨源 HTTP 302 目标的检查，目标站点没有收到被拒请求。HTTPS 隧道和上游代理组合尚未单独验证。

`ea62911` 和 `0f95b74` 为每次测试步骤分配独立标识和时限。Rust 记录开始和结束，超时后仍保留步骤及已发布的附件。Windows 试过并发步骤乱序结束、异步子步骤与 120 ms 硬超时。跨模块异步助手和相同表达式的并发递归仍可能丢失父级。

`ce0818c` 增加 Selenium Grid 分配及释放。Windows 用本机模拟服务分配临时 Chrome 的 CDP 连接，核对页面标题、额外配置、会话释放，以及经 CLI 环境传入的未授权跨源地址被拒且会话仍被释放。未连接真实托管集群。

`5d93104` 为浏览器服务增加 allowedHosts 和前台 Grid 分配。`1b92ad9` 限制了启动握手的栈占用，Windows 调试构建可带真实浏览器启动夹具。

`d67f679` 和 `a4ace9d` 将断言、浏览器操作、附件和输出按尝试保存在报告和 test.trace 中。Windows Chromium 两张不同颜色的图片产生 2343 个差异像素，已在报告和追踪页检查预期图、实际图、差异图及交替查看。多上下文时用例记录附在首个追踪包内。无浏览器夹具也能单独输出测试追踪。

`4e5814c`、`8a63088`、`9e1fa96` 和 `5198b50` 在 Rust 链接内置 API 和明确授权的项目文件，增加作用域释放、TypeScript 和 JSX 转换及原始位置映射。普通 .js 不经过 JSX 转换。Windows 空 PATH 验证过类字段初始化顺序、枚举、样式导入、源位置及 await using 逆序释放。独立录制器常以异步自执行函数结尾，入口必须等待该 Promise。Chromium 实测存图、关闭并在末尾抛错，结果含原始文件和行号。路径计算不会开放文件 API。

`f420f03` 和 `79bcf9a` 支持后台标签、表单关联自定义元素、按文档缩短链接、Buffer 和有序表单。Windows Chromium 及本地 HTTP 服务验证了折叠内容、无名 Cookie、JSON 媒体类型、查询和正文顺序、二进制截图及 Blob 副本。

`663de50` 统一 CLI 与 MCP 页面求值格式。Windows Chromium 已核对元素、JSON 文件、Map、BigInt 和单次副作用。`6f6fbe7` 接入 config-print 及按会话固定的操作和导航时限。已核对命令行、环境和配置优先级，自定义测试 ID、生效视口、配置脱敏和带 BOM 项目文件。自动发现的配置只应用数据项，文件和程序路径需要显式授权。

从 `8f7e0d2` 到 `103c8e5`，直接 CLI 的显式配置和预设与 MCP 共用初始化与连接规则。Windows 空 PATH 调试构建在临时 Chromium 和本机 Playwright 协议服务核对了首个文档、多个上下文、配置及会话优先级、注册与撤销、协议冲突和外接时拒绝来源限制。直接 CLI、run-code、run 依次通过同一页面闭包，计数为 1、2、3，新标签从 1 开始。`open` 会为无上下文的服务创建私有页，`attach` 和 `connect` 保持原有页面清单。自动发现的文件不授权初始化、外接或发布。回归入口为 `tests/browser.py` 的 `check_direct_options` 与 `check_servers`，后一项只单独核对了新增的连接行为。

2026-12-29，`103c8e5` 的 Windows x64 Release CLI（Rust 1.100.1，Clang-cl，Ryzen 9 9950X，Chrome for Testing 159.0.8154.112，无头默认视口及回环 HTTP）为 78,216,704 字节，独立目录只放该文件，`.github/scripts/package.py` 核对动态导入仅系统库。空 PATH 运行 `return 6*7`，复制后首次 2660.089 ms，后续 6 次中位数/P95 为 72.479/74.423 ms。脚本内启动浏览器到导航完成 730 ms，点击按钮后读取文本 24 次中位数/P95 为 2/4 ms。空闲 1.75 秒期间仅采样 run 进程，RSS 18.45 MiB，CPU 时间增量为 0 ms。复制后首次启动偏慢的原因未定。本次未重测 Linux，也不代表托管服务或其他引擎的性能。

## 后续核验

- 固定版本的脚本与通道对照覆盖 34 种协议接口、326 个方法，29 种运行时对象检查过 526 个成员。仍需区分名称对应与实际行为。`f5a2cbf` 已核对异步监听和路由清理的等待、忽略错误与回退。
- 固定 Playwright 核心 `packages/playwright-core/src/tools/cli-daemon/commands.ts` 中的 100 个公开命令均有入口，另有隐藏命令 config-print。4 个存储查询和清空命令在 `settings.rs` 及 `client/operations.rs` 按前缀分发。隐藏的 tray 只有声明，未计入公开命令。此项为源码对照，不能据此推断全部选项和输出相同。
- 固定 MCP README 的 72 个工具、158 个参数名已对应。原生浏览器及 Rust HTTP 请求保留证书验证，测试 CA 只在明确指定的来源生效，与官方 `--ignore-https-errors` 不同。
- 后续按真实环境核对 Android Chrome、真机 WebKit、IDE 和托管 Grid。新增功能主要在 Windows 调试构建核对。Release 数据只对应上面注明的版本和操作。

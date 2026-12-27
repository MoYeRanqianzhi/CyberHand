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

主分支截至 `ac6f552`，已接入 Chromium CDP、官方和自有扩展、定位和输入、上下文、配置、状态、下载、事件、网络、HAR、WebMCP、CLI、嵌入脚本、Harness 浏览器任务和显式 MCP。入口和隔离规则见 [浏览器指南](../../docs/browser.md)。控制者、实例 UUID、会话、上下文、标签和初始登录态是独立的概念。复用预设不应隐式共享运行时数据。桌面浮窗单实例约束保持原样，多个浏览器控制者可以并行工作。

Windows 上用隔离的 Chrome for Testing 159 和本地 HTTP 页面运行了 `crates/computer-use/tests/browser.rs`、`browser::extension::tests`、`tests/browser.py`、`tests/browser_mcp.py`、`browser::host::tests` 和 `tests/agent.rs` 的浏览器用例。两个 Harness 测试使用独立的控制器和真实浏览器，尚需验证浮窗界面。用 `CH_TEST_BROWSER` 指定测试浏览器，`CH_TEST_PLAYWRIGHT_EXTENSION` 指定官方扩展目录。CLI 用例须传可执行文件路径。依赖都是随二进制编译的，浏览器和可选扩展是用户提供的目标。

截至 `1673b6e`，已补 HTTP 和 WebSocket 动态路由、独立及共享 Cookie 的 API 请求、对象和元素句柄、跨源框架进程切换、专用 Worker、上下文继承、可释放的初始化脚本和页面绑定。Windows 上的宿主退出测试使用临时配置和独立进程，验证一个浏览器随宿主退出、另一个仍可用。MCP 调试构建的主线程栈溢出曾发生在启动和 HTTP 请求路径，改动异步边界后须重跑 `tests/browser_mcp.py`。该测试还会取消一个在网络路由中等待页面绑定的脚本。

核对官方 CLI 和 MCP 的共同缺口包括追踪、视频、录制、人工审阅和调试。脚本还需要时钟、WebAuthn、源码覆盖率、状态、完整定位器与断言、测试运行器和其他引擎。继续按公开契约逐项核对，并在对应平台真实运行。工具数量和兼容入口不能作为功能完整的证据。最后复跑 Release 资源消耗、动态导入、空 PATH 和独立嵌入检查。

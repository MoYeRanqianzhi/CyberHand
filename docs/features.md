# 功能与镜头对照

以下是策划时的候选表。初始核对基线为 2026-12-30 本地 CyberHand 主线 `9448ab8`。右栏路径均相对产品仓库。在本片工作树也可以用 `git show 9448ab8:docs/run.md` 读取当时的依据。镜头编号见[分镜](storyboard.md)。表中“主镜”表示要让普通观众读懂动作和结果，“细节”表示可在相应工作界面自然露出，“预览”需单独标识。

## 正片取舍

以[长片剪辑表和来源](production.md)为准。片内保留了读图、录音和参考视频、Skill、MCP、演示文稿、剪辑、脚本、主模型复核、编程与回归测试，最后带出 CLI、Harness、模型入口与发布草稿。独立浏览器录制、测试跟踪、双击 Esc、跨平台安装和各语言嵌入仍可另作教程。模型互联是能力介绍，拍摄中没有连到外部模型或账号，也没有真实开播。

2026-12-30 在 `bc03fba` 复核并补拍两种原生激活动效。Ultrahand 用在分工复核，持续模式用在修改后再查。持续模式需模型渠道声明支持持续推理和托管时钟。两种模式并非默认开启，分派与执行结果取决于模型和任务。详情见该修订下的 `docs/harness.md`、`docs/agent-and-exec.md`、`crates/harness/src/render/activation.rs` 和 `crates/harness/src/glass.wgsl`。

两条片中脚本都经过[分项验证](production.md#与产品对齐)。`check-launch.js` 在本地浏览器跑过两种语言和修正前后两个状态。`review.js` 使用产品的工作流引擎，代理回执由测试宿主提供。复核动作是剧情，测试不访问模型。

## 重点安排给 run 的两次出场

| 入口 | 想让观众记住的事 | 能拍的真实机制 | 不能混淆的地方 |
| --- | --- | --- | --- |
| E、G 主镜 · `cyberhand run`（短名 `ch run`） | 写一次检查，就能把页面全查一遍，改完还可以原样再跑。 | 本地内置 JavaScript，读回工具结果，循环、判断、筛选，返回精简 JSON。可操作浏览器、桌面、批注。CLI 文件入口还支持 TypeScript 转换。脚本无需模型，无需 Node.js。 | 单独运行没有 `workflow`、子代理或任意 Shell。浏览器运行需要相应浏览器环境。脚本成功和页面核对通过是两个不同结果。 |
| F 主镜 · Harness 普通交互主模型的 `run` 工具 | 先分工初查，只把存疑项交另一位复核，汇总给人决定。 | 主模型按需写脚本，`workflow` 配合 `w.pipeline`、`w.parallel`、`w.agent`，按结果选择分支。等待或停止后返回。工作流和子代理受配置及可用名额限制。 | 没有 `/run` 斜杠指令。`ch agent`、子代理、全双工通话的工具列表都没有 `run`。脚本不能直接调用 `shell`、`mcp` 或嵌套 `run`。切回主模型再展示这些普通工具。 |

来源为 `docs/run.md`、`.agents/skills/cyberhand-cli/references/run.md` 及 `.agents/skills/cyberhand-harness/references/editor.md`。两个入口可各自工作。脚本的结果交给 Harness 时要拍清楚是谁把结果带回去，避免虚构自动联动。演示批量检查的数量是场景设计，真实运行回执单独存证。

## 在具体工作中露脸

| 功能 | 拍在哪里 | 表述边界与依据 |
| --- | --- | --- |
| Harness 浮窗、选区、附件、截图、语音、结果卡片和任务时间线 | A、B、G 主镜。选中旧时间，唤起浮窗，回看交付预览。 | Windows 与 X11 常用 Alt+X，macOS 为 Option+X。可按实际环境调整。见 `docs/harness.md`。 |
| 多模态 `read` | B 主镜。先展示目录，再读图片、音频、视频和文字，分别影响构图、时间、剪点和规范。 | 需所选协议、部署、格式均支持。遇到不支持的模态不会自动换模型、抽帧或转写。附件与主动读取是两种动作。见 `docs/agent-and-exec.md`。 |
| Skills 与 MCP | B 细节。读取项目 Skill 的格式约定，通过已接入的 MCP 工具取活动资料。 | 内置 Agent 可发现 Skill、接入配置好的 MCP 服务。另一个方向是 `ch mcp` 对外提供能力。外部 Agent 接入时浏览器需显式启用。见 `docs/agent-and-exec.md`、`docs/desktop-control.md`、`docs/browser.md`。 |
| 桌面感知、输入、批注、独立彩色指针 | C、D 主镜。批注点出错处，光标分工修改，各自回读。 | 无障碍任务能操作独立控件。真实坐标输入共享锁，串行进行。批注可点击穿透。万屏与光标数量是视效，无并发或速度承诺。见 `docs/desktop-control.md`、`crates/harness/src/pointer.rs`。 |
| 浏览器自动化、录制与回放、测试、报告、追踪 | E、G 主镜。录一次报名操作，脚本复用检查步骤，按结果放大错误位置。 | 可选 `ch codegen` 录制、`ch run` 运行独立脚本、`ch test` 执行测试、`ch trace` 回查。不要把独立脚本直接画成测试报告生成器。见 `docs/browser.md`、`docs/run.md`。 |
| 人工接管、停止、追加指示 | F 主镜。人在独立桌面任务中双击 Esc，停住，等待新指令。 | 默认双击 Esc 适用 Windows、macOS、X11。收到 `user_stop` 丢弃后续动作。已产生的效果不会自动撤销。纯浏览器命令行脚本可用 Ctrl+C。见 `docs/desktop-control.md`、`docs/run.md`。 |
| Coding Agent 工具 | H 主镜。读取 Rust 源文件，在文件权限内 `write`、`edit`，主模型用 `shell` 跑测试，审阅差异，必要时子代理复查。 | 还可按配置使用网页搜索、抓取和 MCP。开发镜头需保留代码来源、真实命令与实测结果，模拟操作与历史发版分开。见 `docs/agent-and-exec.md`、`docs/configuration.md`。 |
| CLI 与 Harness 分开使用 | A、E、I 主镜。浮窗直接处理素材，独立终端跑检查。 | `cyberhand` / `ch` 与 `cyberhand-harness` / `chh` 可分别安装和使用。原生单文件 CLI 的桌面能力不依赖 Harness，选用模型仍需模型服务。见 `docs/install.md`、`README.md`。 |
| DeepSeek API | B、I 细节。设置面板选择模型或语音、搜索、抓取服务，让一次检索或转写落在工作里。 | 对话、转写、播报、搜索与抓取按部署和配置分别启用。不能暗示一个模型自动支持全部媒体与服务。见 `docs/configuration.md`、`docs/agent-and-exec.md`。 |
| 支持全双工模型 | B 或 F 细节。千问实时通话中途插话，旧回答停止。显式开启主屏共享后再指向任务。 | 与普通语音输入分开。插话可能留下已执行的部分操作。通话结束再进入主模型工作流。见 `docs/harness.md`。 |
| OpenAI Skydive 登录 | I 预览。账号页露出浏览器登录或设备码选项、账号切换。 | 基线已有 Skydive 视频传输。单独核查的桌面通话和登录体验在 `feat/skydive-live` / `origin/preview/skydive` 的 `c5c80fd:README.md`，需服务授权。勿露出真实账号、验证码或密钥。普通 ChatGPT 登录不代表有权限。 |
| 开源、平台与嵌入 | I、J 细节。不同平台的真实工作界面，Rust 工程、C ABI、Python 宿主、GitHub Releases。 | Windows、macOS、Linux 能力按各平台限制拍摄。Rust 库可在进程内直接用，无需 CLI、常驻服务或模型。见 `README.md`、`crates/computer-use/README.md`、`crates/computer-use-ffi/README.md`。 |

## 出片前的版本核对

1. 检查主线、本片采用的源文件、实际使用的二进制和公开 Release。四者可能处于不同版本。分支预览能力保留标识或移到独立镜头。
2. 仓库地址固定写作 `github.com/MoYeRanqianzhi/CyberHand`。片内版本统一为 `0.1.0`。发布页为示意，去掉具体提交号、发布日期和最新版本标识。真实验证版本留在[排练记录](rehearsal.md)。不能由片中画面推断已对外发布。
3. 不沿用旧片“21.6 MB”、手写 AVX2 已进入发布版等印象。若要上性能数字，需在对应版本、分辨率、平台、配置下核实，并有可读的测试条件。若放不下就让镜头展示完成的工作。

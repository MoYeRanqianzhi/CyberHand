# 待办

## 双语教程

- [ ] [安装与配置第三剪](plan/tutorial-video.md)。按渠道设置输入模态，补齐一键安装、托盘与直接编辑配置，重录两版并复核独立重建。

## 浏览器

- [ ] [浏览器自动化和测试](plan/browser.md#后续核验)。脚本、CLI、MCP 已有接口对照，继续核对设备、编辑器和远端环境的实际行为。功能齐备后再做深度性能优化。

先看[功能实测表](plan/manual-testing.md)，区分真人已通过、已发现问题、改动后待复测和暂无真人实测记录的场景。

## CyberHand Harness 实机验收

- [x] [macOS 可信发布](plan/product-architecture.md#macos-原生验收与首次发布)。CLI 与 Harness 的 Apple Silicon、Intel 四个独立 npm 包已注册并绑定 GitHub Actions。
- [ ] [macOS 原生验收与签名](plan/product-architecture.md#macos-原生验收与首次发布)。补齐授权后的真机操作、Apple Silicon 桌面验收、Developer ID 签名与公证。
- [ ] [严重，复测双击 Esc 后的系统指针恢复](plan/manual-testing.md#改动后待真人复测)。在 Windows 连续坐标操作中随机打断，确认真实可见性。
- [ ] [复测继续按钮、取回焦点和强制停止](plan/manual-testing.md#改动后待真人复测)。核对浮窗打开、收起和另一个应用获得焦点的情形。
- [ ] [复测浮窗透明区域](plan/manual-testing.md#改动后待真人复测)。在不同屏幕缩放下核对点击穿透和附件边缘。
- [x] [中文输入与大图预览](plan/product-architecture.md#正文附件与下方预览)。用 Fcitx 5 拼音实测附件前后输入，检查大图收起、原路径换图、重新唤回的像素和资源释放。
- [ ] [附件跨屏显示](plan/product-architecture.md#正文附件与下方预览)。在真实混合缩放双屏上核对正文位置、候选窗口、下方预览和拖动命中。
- [x] [Linux 常驻与唤回](plan/product-architecture.md#托盘常驻与唤回)。隔离桌面已验证托盘宿主两次重启、布局变更、快捷键冲突和布局恢复。
- [ ] [真实桌面唤回](plan/product-architecture.md#托盘常驻与唤回)。核对 Windows 通知区重启和键盘布局变化，另测休眠后恢复。
- [ ] [流光主光标](plan/product-architecture.md#流光主光标)。在 Windows 单独核验用户可见的箭头和标签像素，区分系统捕获排除与实际屏幕显示。
- [x] [选区与附件](plan/product-architecture.md#把当前选择加入草稿)。已核对引用、选区截图、同名文件、移走及拒绝读取、超限和离线图片预览。
- [x] [X11 文件管理器和文字选择](plan/product-architecture.md#把当前选择加入草稿)。实测 Thunar 和 PCManFM 菜单多选、显式粘贴、地址栏引用和 GTK 密码框拒绝。
- [ ] [Windows 文件管理器](plan/product-architecture.md#把当前选择加入草稿)。验收多个资源管理器标签、实际同步盘与云端占位文件。
- [x] [流式语音转写](plan/product-architecture.md#语音输入与音频附件)。复用原有地址和认证配置，覆盖实时修正、撤销、回答与取消。自备识别服务的质量需要另行验证。
- [x] [唤醒与指令判断](plan/product-architecture.md#语音唤醒待命优化)。已验证指令才提交、闲聊丢弃、浮窗打开和收起时均恢复监听，以及强停关闭监听。合成音频使用回环判定，真人识别率另测。
- [ ] [简化唤醒词配置，评估语音唤醒与话轮结束模型](plan/product-architecture.md#语音唤醒与指令判断)。后续重点减少需要手填的词条，保留现有 API，暂缓调优。AudioJev 是待评估候选。

## CyberHand Harness 可用后的 Agent 长期实测

- [x] [用实际任务做综合验收](plan/product-architecture.md#长期使用验收)。用真实主模型和两个子代理核对图片、文件、网页、跨应用操作、提问、报告和来源。长期体验仍需在日常使用中观察。
- [x] [验证长任务可靠性](plan/product-architecture.md#完成与上下文压缩)。用回环模型触发 5 次自动压缩并跨进程恢复，核对目标、文件进度和压缩期间送达的子代理报告。
- [x] [连接实际 MCP 服务](plan/product-architecture.md#工具与子代理)。已核对两代协议的工具分页、取消和服务端失败，以及实际截图交付。
- [x] [网页读取与搜索协议](plan/product-architecture.md#搜索与网页读取)。实际读取 IANA，核对回环服务的来源、翻页、失败和请求次数。
- [ ] [已开通服务的原生搜索与外部检索账单](plan/product-architecture.md#搜索与网页读取)。三个协议的测试网关均未返回检索结果，独立服务还需相应凭据与计费记录。
- [x] [验证异常中断与恢复](plan/product-architecture.md#异常中断与恢复)。覆盖连接中途断开、请求失败、宿主退出和写入成功但回执丢失，恢复两次核对无重复操作。
- [x] [核对工具权限与不可信内容](plan/product-architecture.md#工具权限与不可信内容)。恢复会话后主模型与子代理的权限测试通过。普通音频中夹带的写文件指令仍可能被执行，按用户决定暂缓限制。
- [x] [测量重叠合成语音](plan/product-architecture.md#多模态输入)。已记录同一模型的干净语音、两档背景播报和附件行为，重叠语音识别存在错误。
- [ ] [真人重叠语音](plan/product-architecture.md#多模态输入)。在实际麦克风和环境中单独测量发话人区分能力。
- [ ] [待定，单独实现全双工外放回声消除并实测](plan/product-architecture.md#全双工外放回声消除)。核对只播报时的误打断和真人同时说话时的漏检。

## 桌面操作实机验收

- [ ] [评估无障碍通道的局部快照与增量快照](plan/computer-use.md#无障碍通道的局部快照与增量快照)。验证引用安全，分别测量原生读取开销和模型上下文用量。
- [ ] [核对实体键盘双击 Esc 的时间边界](plan/computer-use.md#实体键盘停止快捷键)。防误停已通过真人实测，另行记录两次按下间隔刚超过 400 毫秒时的操作回执。
- [ ] [验收 Windows 混合 DPI 和负原点](plan/computer-use.md#windows-混合-dpi-和负原点)。在无遮挡双屏上核对副屏输入、跨屏窗口、光标热点和实际像素。

## 后续集成和分发

- [x] [核对 CLI 命令风格与跨进程读图方式](plan/agent-integration.md#通用-cli)。保留临时路径、显式路径和内存传递，增加只读 stdio MCP。
- [x] [验证可选的会话传图](plan/agent-integration.md#首批验证)。Codex、Pi 新建和恢复均已用真实客户端连接回环模型，核对当前轮图片。
- [x] [逐步覆盖主流 Agent](plan/agent-integration.md#后续适配)。Claude Code、dsh、OpenCode、Gemini CLI 已按相同方法验证。
- [x] [通过 C 接口嵌入桌面核心](plan/product-architecture.md#通过-c-接口嵌入桌面核心)。独立打包动态库、头文件及示例，C 与 Python 已验证进程内取图和资源释放，双屏、控件以及停止与取消在隔离桌面验证。
- [x] [同时分发 CLI 和桌面产品](plan/product-architecture.md#构建与分发)。两端完成独立运行和合装检查，含空 PATH、系统导入、别名、嵌入文档及核心依赖图。各次发布渠道状态以对应标签的 Release 工作流为准。

## 后续性能调优

- [x] [待命音频过滤与按需重连](plan/product-architecture.md#语音唤醒待命优化)。覆盖底噪、孤立脉冲、起音、尾音和长停顿后全新连接，已在本地唤醒 API 验证合成样本。
- [x] [减少待命复制与话轮重复建连](plan/product-architecture.md#语音唤醒待命优化)。待命帧按需交给发送端，复用同一录音的 HTTP 客户端。
- [x] [语音持续待命开销](plan/product-architecture.md#语音唤醒待命优化)。在私有麦克风中连续 30 分钟静音，核对实际上传量、进程 CPU、内存及两次触发后的处理。
- [ ] [真人语音测量](plan/product-architecture.md#语音唤醒待命优化)。核对真实背景人声、远场、播报回声、噪声、误唤醒与漏识别、端到端延迟和持续占用。
- [x] [长期驻留开销](plan/product-architecture.md#托盘常驻与唤回)。对比使用后收起和首次唤出前各 15 分钟的进程计数，记录前后唤回延迟。
- [ ] [日常图形资源占用](plan/product-architecture.md#托盘常驻与唤回)。结合真实 GPU 上的日常使用记录，决定是否回收字体和图形设备。

---
name: tutorial-video
description: 更新第一课的安装画面、模型、配音或播放器时读取。
metadata:
  type: project
  scope: tutorial-video 分支第一课的原生画面、曼波配音与双语播放器
  status: active
  last_verified: 2026-12-31
---

第一课保留可独立重建的原生画面和逐句配音。先按[制作指南](../../docs/tutorial-video.md)判断要重录回复、重拍产品、重录旁白还是只需更新讲义和播放器。发布用的[源码包](../../tutorial/source.py)取自已提交的文件，不会带上工作区内未提交的改动。

**Why:** 最初的首条消息让小模型同一轮调用 `show` 和 `handoff`，Harness 拒绝了这组调用。只结束任务不会显示正文卡片。命令行只要求模型回复 OK 时，它有时会加问候语。重拍输入框而保留旧输出会把不同任务拼在一起。曼波合成时可能连读两个 h。两种语言的语速不同，只按整句时长比例切换会跳到另一个字母或另一个输入选项。

**How to apply:** 改[首条消息](../../tutorial/lessons/prompts.json)后先用 [reply.py](../../tutorial/capture/reply.py) 取得双语 `show` 回复，再取景。更换本地模型时还要用 `--cli` 重录终端。命令行示例明确要求调用 `handoff` 返回 OK。检查配置时分别核对渠道、实际保存的输入选项和工具调用。模型声明的输入能力不保证相应协议能发送该附件。

中文品牌发音按[改一句话](../../docs/tutorial-video.md#改一句话)处理，字幕、界面和讲义始终使用正式拼写。合成 `ch` 和 `chh` 时保留 [record.py](../../tutorial/voice/record.py) 的独立字母分段。重录后检查按键、字幕与跨语言跳转的时间，中文额外解释的那个 h 只在中文点亮。语言开关留在播放器，影片内保留操作、字幕和片尾署名。不要把制作检查信息印进课程。权重不入库，配音的[署名及复用条件](../../tutorial/assets/narration/README.md)单列。

调整配音后按两版各自的起音和点击时刻标记同一动作。章节跳转要检查暂停时的实际显示帧。30 帧每秒时，切入 305 毫秒仍能看到上一章的标题。让[播放器导出](../../tutorial/export.py)根据片头留白选择开口前的清晰帧。改动后从解压的离线包测试 `#auto`、`#tray` 和 `#files`，逐字母、逐个输入选项切换语言。

**Evidence:** 2026-12-31，`c7a720c7` 的 Ollama `qwen3.5:4b` 实录得到[两张回复卡](../../tutorial/assets/replies.json)「已连接」与「Connected.」和[终端结果](../../tutorial/assets/terminal.json)「OK」。本次定稿在[安装章节](../../tutorial/lessons/10-manual.json)统一讲 Linux 快捷键，安装画面用示例版本 `1.1.4514`，避免每次升级都要重剪。[实际安装输出](../../tutorial/assets/commands.json)单独保留，供制作核对。

2026-12-31，从 `cb3121aa` 的独立源码包离线重建，讲义包内 21 个文件逐字节相同。未安装 Torch 或 GPU 扩展的环境能用 CPU 重建双语命令拼读、托盘、配置目录和回复卡。高清离线包和 4K 播放器的两版各 27 个章节首帧与目标帧相符，11 个对应字母和 28 个勾选动作跨语言切换后保留进度、暂停和倍速。

**Recheck when:** Harness 的展示或交接规则、首条消息、演示模型、输入类型、配音、帧率或播放器跳转方式改变时。

---
name: tutorial-video
description: 修改双语安装教程的取景、配音或第一张回复卡片前读取。
metadata:
  type: project
  scope: tutorial-video 分支第一课的原生画面、曼波配音与双语播放器
  status: active
  last_verified: 2026-12-31
---

第一课以经过选择的产品画面和逐句配音为重建输入。一般改动先用[双语构建指南](../../docs/tutorial-video.md)中的对应步骤。重新合成、重新调用模型、重拍原生界面分开进行。

**Why:** 最初的首条消息让小模型同一轮调用 `show` 和 `handoff`，Harness 拒绝了这组调用。单独完成任务也不会显示正文卡片。若改写首条消息后只重拍输入框，就可能把新提示词与旧结果拼在一起。曼波整句合成时，即使给相邻字母加逗号，也可能把两个 h 连读成一个。两版旁白语速不同，只按整句时长比例切换语言会跳到另一个字母。

**How to apply:** [首条消息](../../tutorial/lessons/prompts.json)要求单独调用 `show`。修改这条消息后用 [reply.py](../../tutorial/capture/reply.py) 取得两种语言的实际回复，审阅 [replies.json](../../tutorial/assets/replies.json) 后再取景和封装。

中文品牌发音按[改一句话](../../docs/tutorial-video.md#改一句话)处理，字幕、界面和讲义始终使用正式拼写。合成 `ch` 和 `chh` 时保留 [record.py](../../tutorial/voice/record.py) 的独立字母分段。重录后检查按键、字幕与跨语言跳转的时间，中文额外解释的那个 h 只在中文点亮。语言开关留在播放器，影片内保留操作、字幕和片尾署名。不要把制作检查信息印进课程。权重不入库，配音的[署名及复用条件](../../tutorial/assets/narration/README.md)单列。

**Evidence:** 2026-12-31 使用 Ollama 的 `qwen3:4b` 取得「已连接」与「Connected」，两个任务均先 `show`，再 `handoff`。提交 `77ded3dc` 保留了两张卡及取景输入。

2026-12-31 第二剪的配音和播放器见 `71f0e14f`、`7e82c00e`。同一模型重录 8 处中文品牌名和 3 段命令及其英文对应句，22 段原始录音的采样数均与定稿相符。高清离线包从 `#npm` 进入，按 11 个对应字母切换语言，均保留了拼读位置、暂停状态和 1.25 倍速。单独导出源码后，在无 Torch 的环境中重建讲义，压缩包内 21 个文件逐字节相同。每种语言各 6 个镜头通过独立 CPU 渲染和音画比对，包括片头、三处命令拼读、Go 请求头和首张回复卡。

**Recheck when:** Harness 改变展示或交接规则、首条消息或演示模型改变、配音来源、分段录音、镜头起音时间或播放器跳转方式改变时。

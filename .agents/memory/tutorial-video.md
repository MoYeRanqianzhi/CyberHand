---
name: tutorial-video
description: 修改双语安装教程的取景、配音或第一张回复卡片前读取。
metadata:
  type: project
  scope: tutorial-video 分支的第一课及其取景脚本
  status: active
  last_verified: 2026-12-31
---

第一课以经过选择的产品画面和逐句配音为重建输入。一般改动先用[双语构建指南](../../docs/tutorial-video.md)中的对应步骤。重新合成、重新调用模型、重拍原生界面分开进行。

**Why:** 最初的首条消息让小模型同一轮调用 `show` 和 `handoff`，Harness 拒绝了这组调用。单独完成任务也不会显示正文卡片。若改写首条消息后只重拍输入框，就可能把新提示词与旧结果拼在一起。

**How to apply:** [首条消息](../../tutorial/lessons/prompts.json)要求单独调用 `show`。修改这条消息后用 [reply.py](../../tutorial/capture/reply.py) 取得两种语言的实际回复，审阅 [replies.json](../../tutorial/assets/replies.json) 后再取景和封装。中文发音修正在 `say` 和短语词典中完成，保持字幕和讲义中的正式拼写。观众看到具体操作和结果，检查条件留在构建指南。权重不入库，配音的[署名及复用条件](../../tutorial/assets/narration/README.md)单列。

**Evidence:** 2026-12-31 使用 Ollama 的 `qwen3:4b` 取得「已连接」与「Connected」，两个任务均先 `show`，再 `handoff`。提交 `77ded3dc` 保留了两张卡及取景输入。将 `85f08daa` 的 `tutorial/` 单独导出后，无 Torch 环境通过两种语言的片头、Go 请求头和首条回复 CPU 渲染与音画比对。另在独立配音环境重录后两组镜头，四段样本数均与定稿相同。

**Recheck when:** Harness 改变展示或交接规则、首条消息或演示模型改变、配音来源与授权条件发生变化时。

---
name: film-rebuild
description: 局部修改场景、界面、动作表或时长后，判断哪些缓存必须删除重做
metadata:
  type: project
  scope: promo-film 分支的 .cache 与成片
  status: active
  last_verified: 2026-12-24
---

已有的帧不会重做，渲染脚本只看文件在不在，不看它是否过时。改了场景而不删旧帧，成片里会新旧混杂，校验也查不出来。

**Evidence:** `film/stage/run.py` 跳过已存在的 EXR。`film/shoot.py` 每次都会重跑准备步骤和光子追踪。界面截图按网页内容和动作表的指纹更新，见 `film/prep/office.py`。

**Why:** 两种语言合计约 9,200 帧，断点续渲比自动失效更重要。

**How to apply:**

- 改 `film/stage/kit.py`、`pearl.py`、`dusk.py`、`film/model.py`、`film/env.py` 会影响所有镜头。
- 改 `film/prep/crew.py` 或 `film/stage/office.py` 会影响 `swarm`、`esc`、`done`，配乐也要重写，因为点击声来自同一张表。`craft` 的玻璃块用到了界面截图。
- 改 `film/solids.py` 会影响 `drag` 和 `type` 的立体字。
- `draw` 的结尾落在 `paint` 的第一帧上，`ask` 的结尾落在 `prism` 的第一帧上。改后一个镜头的开头，前一个镜头也要重渲。
- 改 `film/plan.py` 的长度会移动其后所有声音，镜头内部的关键帧不变。
- 只改 `film/titles.py`、`film/grade.py`、`film/pixels.py`、`film/words.py` 里的叠加字幕，或 `film/prep/tour.py` 里名牌的偏移时，重新合成即可。`page`、`title`、`click`、`drag`、`type`、`done`、`end` 的文字印在场景里，要重渲。

**Recheck when:** 渲染脚本改成按内容判断是否重做时。

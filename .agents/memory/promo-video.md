---
name: promo-video
description: 查找或发布《一笔山河》和《给 AI 一双手》时读取
metadata:
  type: project
  scope: 《一笔山河》和《给 AI 一双手》的制作分支
  status: active
  last_verified: 2026-12-28
---

在 `MoYeRanqianzhi/CyberHand` 保留 `promo-video`（《一笔山河》）和 `promo-film`（《给 AI 一双手》）两个远端分支。后续发布只推送标签，不再更新这两个远端分支。

**Why:** 两部片子的制作历史独立于产品开发。推送分支后，GitHub 在仓库首页提示创建 PR。两部片子都无需合入主线。

**How to apply:** 标签指向对应工程的提交，使用 `promo-YYYY-MM-DD` 形式，避开[软件发布工作流](../../.github/workflows/release.yml)的 `v*` 触发条件。MP4 作为 Release 附件上传，不进 Git。发布时设置 `--latest=false`，让安装脚本继续指向软件版本。

**Evidence:** 2026-12-28 用户提供了两个分支的提示截图，并明确选择保留分支、让提示自行消退，后续只发标签。已核对 [《一笔山河》](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/promo-2026-12-20) 和 [《给 AI 一双手》](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/promo-2026-12-24) 的标签、附件 SHA-256 和发布前后的软件 Latest。

**Recheck when:** 分支改名、迁移或成片存放方式改变时。

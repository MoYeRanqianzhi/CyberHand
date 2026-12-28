---
name: promo-video
description: 查找或推送 CyberHand 宣传片制作工程时读取
metadata:
  type: reference
  scope: 《一笔山河》和《给 AI 一双手》的制作分支
  status: active
  last_verified: 2026-12-28
---

两个制作分支都属于 `MoYeRanqianzhi/CyberHand`，各有独立的提交历史。`promo-video` 保存《一笔山河》的工程，`promo-film` 保存《给 AI 一双手》的工程。分支中保留封面和制作素材，导出的 MP4 不进 Git。

**Evidence:** 2026-12-28 用户明确要求在同一仓库推送。已用 `git ls-remote` 核对 [promo-video](https://github.com/MoYeRanqianzhi/CyberHand/tree/promo-video) 和 [promo-film](https://github.com/MoYeRanqianzhi/CyberHand/tree/promo-film)，并用 `git rev-list --objects` 确认两条分支的历史均无 MP4。

**Recheck when:** 分支改名、迁移或成片存放方式改变时。

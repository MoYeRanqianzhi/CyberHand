---
name: film-claims
description: 产品发布新版本、性能数据变化或核对宣传口径时，查片中每个说法的依据
metadata:
  type: project
  scope: promo-film 分支的字幕和画面中的事实陈述
  status: active
  last_verified: 2026-12-24
---

字幕里会过期的说法有五处，都在 `film/words.py`。

- **20 毫秒**：主仓库 README“性能实测”的 20.38 毫秒，画面底部的注释同时给出条件。
- **cyberhand.exe，21.6 MB**：v0.1.0-alpha.8 的 Windows x64 CLI，21,576,704 字节。
- **四个 Agent 的名字**：主仓库 `.agents/plan/agent-integration.md` 中经真实客户端验证的几个。
- **片尾网址**：公开仓库的地址。
- **连汇编都亲手写**：README 用过“为了极致性能，我们不惜手写汇编”。`docs/jpeg-avx2.md` 说明手写版没有稳定胜出，发布版保留 Rust 版，自有代码里没有手写内联汇编。所以片中只说“亲手写”这件事，不说成品里有。

**Evidence:** 2026-12-24 对照主仓库 `4609603` 的 README、`docs/jpeg-avx2.md` 和发布文件大小逐条核对。

**Why:** 宣传片会脱离仓库单独传播，观众看不到 README 里的限定条件。

**How to apply:** 改数字时连同 `see.note` 和 README 的依据表一起改。片尾的网址在 `end.url`，取自主仓库 README、`origin` 和 npm 元数据，三处一致。

**Recheck when:** 发布新版本，或仓库改名、迁移时。

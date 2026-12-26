---
name: ai-disclosure
description: When opening or reviewing a pull request that a language model helped write, or writing its commit messages.
metadata:
  type: feedback
  scope: CyberHand contributions, pull requests and commit messages
  status: active
  last_verified: 2026-12-26
---

Disclose any language model involvement in the pull request description, naming the model with its version and the agent tool that drove it. Do not add an `Assisted-by` commit trailer for this. The full policy is in [docs/CONTRIBUTING.md](../../docs/CONTRIBUTING.md#ai-辅助贡献).

**Why:** The maintainer wants the disclosure where reviewers decide on a contribution. Model-written code without disclosure is rejected, and only purely human-written code is exempt.

**Evidence:** User statements on 2026-12-26 while the contributing guide was written: the policy itself, then “不加入assisted-by” and “注意要求是pr中披露”. See `a4e8994` and `0791c75`.

**How to apply:** Add a disclosure section to the pull request description of any model-assisted change, and leave commit trailers out of it.

**Recheck when:** The AI section of the contributing guide changes.

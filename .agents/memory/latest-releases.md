---
name: latest-releases
description: Before changing how releases are published, or writing install commands in the READMEs, docs/install.md or the install skill.
metadata:
  type: project
  scope: CyberHand GitHub releases, npm dist-tags and install instructions
  status: active
  last_verified: 2026-12-26
---

Every release, alpha builds included, is published as the GitHub latest release and under the npm `latest` dist-tag. Install instructions therefore download from `releases/latest`, leave out the scripts' version option, name npm packages without a tag, and fetch the install skill and guide links from `main`. Cargo is the exception: `cargo install` skips pre-release versions unless `--version` names one, so the Cargo examples carry the current version. The release steps live in [docs/install.md](../../docs/install.md#发布流程).

**Why:** GitHub never treats a pre-release as latest, and npm `latest` held the documentation-only `0.0.0-alpha.0`. While every build was an alpha, install commands had to pin a version and each release rewrote them across the docs. On 2026-12-26 the user chose to publish alpha builds as latest instead.

**Evidence:** The user's choice on 2026-12-26 ("全面改用 latest"). Releases up to `v0.1.0-alpha.12` were pre-releases with the npm tag `next`. The policy changed in `7a47904` and the docs in `33def48`.

**How to apply:** Keep version numbers out of new install instructions except for Cargo, and do not reintroduce `@next`.

**Recheck when:** The first stable release approaches, because later betas or release candidates would then replace it as latest.

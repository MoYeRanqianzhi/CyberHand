---
name: documentation-couplings
description: Before renaming README headings, moving the guides under docs/, or editing the code blocks in crates/computer-use/README.md.
metadata:
  type: project
  scope: CyberHand README.md, README.en.md, docs/ and crates/computer-use/README.md as of v0.1.0-alpha.12
  status: active
  last_verified: 2026-12-26
---

Two scripts read the documentation, and neither complains until a release or a CI run. `.github/scripts/release_notes.py` links `README.md#安装与试用` and `README.md#x86-64-指令集` from every GitHub Release. `.github/scripts/embedding.py` unpacks exactly two `toml` blocks and the first `rust` block from `crates/computer-use/README.md` and builds them outside the workspace. The root README is also the crates.io page of `cyberhand` and is copied into the npm packages. The other maintenance rules for docs live in [docs/CONTRIBUTING.md](../../docs/CONTRIBUTING.md#文档), and the version strings a release bumps are listed in [docs/install.md](../../docs/install.md#发布新版本).

**Why:** On 2026-12-26 the README became a landing page and its guides moved under docs/, so later restructuring can break these links without any local error.

**Evidence:** `.github/scripts/release_notes.py:118`, `.github/scripts/embedding.py:17-22`, `crates/bundle/Cargo.toml:7` and `.github/scripts/pack-npm.sh:83`, read on 2026-12-26.

**How to apply:** Keep the two README headings, or change the script in the same commit. Keep the `toml` and `rust` blocks of the core README in the shape embedding.py expects.

**Recheck when:** Either script changes, or the README headings are renamed.

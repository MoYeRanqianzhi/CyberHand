---
name: cargo-worktrees
description: Reuse native build artifacts across nested worktrees without inheriting two native linker flag lists.
metadata:
  type: project
  scope: Cargo invocations under .worktrees with matching repository and worktree .cargo/config.toml files
  status: active
  last_verified: 2026-12-17
---

**Why:** Cargo combines array settings from ancestor configuration files. Building inside a nested worktree with identical target flags can change the compiler fingerprint and add the same static runtime argument twice.

**Evidence:** On 2026-12-17, a verbose build under the release worktree contained two Linux `-C link-arg=-l:libstdc++.a` arguments. A two-level test project with copies of the repository configuration reproduced the duplicate flag on Linux and duplicate `-C target-feature=+crt-static` on Windows. Invoking Cargo from the outer project with the nested manifest supplied each flag once. Mixing a string and an array for the same setting failed Cargo configuration merging on both hosts.

**How to apply:** When both configurations match, run Cargo from the main checkout with `--manifest-path .worktrees/<name>/Cargo.toml`. To verify a changed configuration, use an isolated build outside the parent configuration tree or validate from the main checkout after integration. Check the final binary's verbose compiler line and imports.

**Recheck when:** The worktree location, target flags or Cargo configuration discovery rules change.

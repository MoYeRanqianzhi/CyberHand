---
name: harness-first-menu
description: Recheck when measuring the first slash or changing the picker texture allocation.
metadata:
  type: project
  scope: CyberHand Harness on X11, with a driver-specific observation on Mesa 25 llvmpipe
  status: active
  last_verified: 2026-12-29
---

**Why:** An X11 window can have its final title and geometry before its first GPU submission. Timing to an XQueryTree match charged the cold draw to the next key. A percentile over repeated opens also hid this one-time cost.

**Evidence:** With a fresh Mesa 25 llvmpipe cache at scale 1, the editor had a 32-row glyph texture and the first menu had 432 rows. A diagnostic build spent about half a second in the first menu submission. Changing only the menu allocation to 512 rows while retaining 432 logical rows eliminated the stall. See the mapping and cold-process checks in [tests/harness.py](../../tests/harness.py), the [allocation](../../crates/harness/src/render.rs) and the [pixel comparisons](../../crates/harness/src/render/tests.rs).

**How to apply:** Use [the Harness measurements](../../docs/benchmarks.md#harness) with `--cold-commands`. Check the visible child at the menu center, record the first slash separately and compare with a new graphics cache per process. For software GL, check both texture axes before changing the size policy. The power-of-two specialization was observed on this driver only.

**Recheck when:** The renderer, sampling path, Mesa version, display backend or first-window timing test changes.

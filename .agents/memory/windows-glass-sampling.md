---
name: windows-glass-sampling
description: Recheck the glass sampler when changing editor visibility or the lifetime of Windows Magnification controls.
metadata:
  type: project
  scope: CyberHand Harness on Windows x64 with live glass refraction
  status: active
  last_verified: 2026-12-22
---

**Why:** A hide immediately after focus can exercise only the pre-map screenshot. On the tested system, creating and destroying a Magnifier after each live sample retained roughly one frame per wake even when the window handle counts stayed flat. Keeping only the API initialization alive could instead prevent successful reads.

**Evidence:** On an isolated Windows desktop at 150% scale, release builds displayed a 936 × 192 editor for 125 ms per cycle. Before reuse, private commit rose from 189.34 MiB at wake 5 to 257.87 MiB at wake 100. With `796c1c3`, it was 189.91 MiB at wake 100 and 189.75 MiB at wake 500. A separate instrumented run of 35 wakes observed a successful read on every wake with a single control and an empty source on suspension.

**How to apply:** Use the Windows case in [tests/harness.py](../../tests/harness.py) with `--samples 100`. Compare private commit and working set separately, and verify the live image still refreshes. The native test in [glass/windows.rs](../../crates/harness/src/glass/windows.rs) checks that a parked host can answer a synchronous message without waiting for another editor wake.

**Recheck when:** The sampler, driver, Windows version, graphics backend or timing of the first visible paint changes.

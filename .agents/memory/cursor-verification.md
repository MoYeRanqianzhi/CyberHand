---
name: cursor-verification
description: How to distinguish the painted indicator, accessibility bounds and cursor when checking visual placement.
metadata:
  type: project
  scope: CyberHand Win32 and GTK accessibility cursor tests
  status: active
  last_verified: 2026-12-17
---

**Why:** Comparing the cursor window to the center of a full accessibility rectangle missed an arrow drawn in blank space. A rendering preview cannot demonstrate placement over a live control.

**Evidence:** The pre-fix Win32 fixture reported x=243 for both tips even though the painted checkboxes occupied x=116..135 and x=351..370. The pixel checks in `tests/accessibility.py` failed on the old positioning logic and passed with `135a350`. The X11 fixture also rejected the old arrow at x=202. On Windows a covering window made both tips land at x=126. Looking up the snapshot's window restored the second tip to x=361 in both one-shot and resident tests with `--cover`. The Windows overlay requests capture exclusion in `crates/cyberhand-use/src/cursor/windows.rs`.

**How to apply:** Run the native fixture on an idle desktop. Run `tests/accessibility.py` with `--cover` as well as without it on Windows. Windows measures the overlay rectangle separately from the control's painted pixels. For visual review, capture the disposable window and the live overlay together using a separate local diagnostic build with only the overlay's capture exclusion disabled. Keep the normal build intact. X11 permits a direct crop of the running fixture. Check default labels as well as the arrow tip.

**Recheck when:** The native renderer, capture exclusion, accessibility geometry, or fixture layout changes.

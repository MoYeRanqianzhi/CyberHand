---
name: windows-pointer-dpi
description: How to verify screenshot coordinates against real Windows pointer movement.
metadata:
  type: project
  scope: Win32 coordinate input and takeover detection on a scaled display
  status: active
  last_verified: 2026-12-17
---

**Why:** A virtualized pointer write and read can agree with each other even when the cursor misses the intended pixel. A wide control receiving an event is insufficient evidence of the actual location.

**Evidence:** On a 2560×1600 Windows desktop at 150% scaling, the build at `e48229f` sent a move to (146, 230). At the same stationary point, `GetPhysicalCursorPos` returned (146, 230) on a DPI-unaware thread and (219, 345) in a per-monitor-aware context. The independent Tk fixture also observed (219, 345). Its pre-click check failed on that build at (162, 192) for target (108, 128). With both native pointer operations scoped to per-monitor awareness, `tests/desktop.py` passed in one-shot and daemon modes.

**How to apply:** Keep the host thread's DPI context scoped to each synchronous native operation. Verify with a separately DPI-aware fixture on a scaled desktop. Compare the pointer against the requested pixel after a move, click and drag, and verify the rendered tip separately as described in [[cursor-verification]].

**Recheck when:** The Windows DPI context, pointer API, screen capture or coordinate conversion changes.

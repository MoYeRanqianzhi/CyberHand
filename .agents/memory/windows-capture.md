---
name: windows-capture
description: Check frame freshness and complete process costs when changing Windows capture.
metadata:
  type: project
  scope: Windows GDI and DXGI on the CyberHand desktop service
  status: active
  last_verified: 2026-12-17
---

**Why:** Releasing a GDI bitmap and its DC did not evict shared desktop pages from the process working set. Measuring only the parent after moving capture to another process omits the graphics driver's active cost. Measuring only response times can also reward already queued, stale frames.

**Evidence:** In a Win32 BitBlt probe on a 4480-pixel-wide virtual desktop, 320×200, 1280×800 and 2560×1600 reads touched 250, 1700 and 5400 shared 4 KiB pages respectively. The last mapping accounted for 21.09 MiB after the DIB was released. A desktop duplication prototype that accepted queued presentations returned the previous color in 19 of 184 alternating marker reads. A second compositor flush in the fixture hid that failure. The same driver could report an invisible DXGI pointer while GetCursorInfo reported a visible pointer over a completely white captured tile.

**How to apply:** Run `tests/windows_capture.py` until it exercises the region under the physical pointer. Check freshly presented colors, odd pitches and windows without changing the user's display settings. Measure the sum of simultaneous working sets and the private resident bytes separately. Check the worker's exit while the connection stays open. Use `tests/benchmark.py` separately for request latency. [[cursor-verification]]

**Recheck when:** The Windows build, driver, display layout, pointer composition, capture API or process lifetime changes.

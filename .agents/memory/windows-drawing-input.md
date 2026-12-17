---
name: windows-drawing-input
description: How to check that a Windows drawing application receives continuous pointer movement.
metadata:
  type: project
  scope: Win32 mouse input for applications that opt into WM_POINTER
  status: active
  last_verified: 2026-12-17
---

**Why:** A successful input call and an accurate final cursor position do not establish that the target received a stroke. Warp-based moves can reach a legacy mouse listener while a pointer listener sees only the press and release.

**Evidence:** On 2026-12-17 the release build at `ca549a8` produced an empty list of held updates in `tests/windows_pointer.py`. A six-vertex closed star in Paint produced one dot with either cursor setting. With absolute virtual-desktop mouse input, the same two strokes drew complete stars. The native fixture observed the ordered corners in one-shot, resident CLI and connected operation.

**How to apply:** Test both `tests/desktop.py` and `tests/windows_pointer.py --interactive` with the binary argument on an idle Windows desktop. Include a closed stroke so a straight chord cannot pass. Check scaled display edges separately as in [[windows-pointer-dpi]].

**Recheck when:** The injection API, movement scheduling, DPI conversion or target application changes.

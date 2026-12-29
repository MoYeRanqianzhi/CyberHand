---
name: macos-window-controls
description: When adapting Harness window controls or adding a dismissible panel.
metadata:
  type: feedback
  scope: Harness custom window controls across platforms
  status: active
  last_verified: 2026-12-29
---

Use translucent colored glass for the traffic lights. Enable them by default on macOS and keep them selectable on other platforms.

**Why:** Mac users expect the controls at the top left. The background should show through each tinted center so the controls share the material of the window. Most of the color belongs at the rim.

**Evidence:** On 2026-12-29 the user requested a macOS default, a Windows option and translucent colored lenses after reviewing the first rendering. The [shader](../../crates/harness/src/glass.wgsl) and [GPU test](../../crates/harness/src/render/tests.rs) cover the tint and transmitted light.

**How to apply:** Use the effective [appearance settings](../../docs/harness.md#浮窗位置与玻璃效果) when placing buttons. Share the [lens geometry](../../crates/harness/src/render/traffic.rs) with hit testing. Show only the actions the window supports and preserve the behavior of the original buttons.

**Recheck when:** The user changes the design direction or Harness adopts a different window model.

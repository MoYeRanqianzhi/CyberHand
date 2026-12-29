---
name: macos-window-controls
description: When adapting Harness window controls or adding a dismissible panel on macOS.
metadata:
  type: feedback
  scope: macOS Harness window controls
  status: active
  last_verified: 2026-12-29
---

Use the macOS traffic-light arrangement for window controls, drawn in Harness's own Liquid Glass style.

**Why:** Mac users should find window actions in their familiar position while the controls share the same material as the floating content.

**Evidence:** On 2026-12-29 the user requested this design for a later macOS UI refinement.

**How to apply:** Keep the macOS layout separate from other platforms. Follow the [implementation plan](../plan/product-architecture.md#macos-窗口控制) when adapting an existing close button.

**Recheck when:** The user changes the design direction or Harness adopts a different window model.

---
name: jpeg-compiler
description: Choose and verify the native compiler when comparing x86-64 JPEG encoding latency.
metadata:
  type: project
  scope: Bundled libjpeg-turbo with NASM on Windows x64 and Debian 12 under WSL 2
  status: active
  last_verified: 2026-12-18
---

**Why:** Clang had the lowest median latency for the mixed frame on both tested targets. Its lead over MSVC was small and the ranking varied by image. On Windows, appending `/clang:-O3` to `/O2` increased the median on all four images in a fixed-core comparison. A cached CMake configuration can silently keep the previous compiler.

**Evidence:** The [release measurements](../../docs/benchmarks.md#simd-与编译器) compare the same [benchmark](../../crates/computer-use/tests/capture.rs) across clang-cl, MSVC and MinGW-w64 GCC on Windows, and Clang and GCC on Linux. With Ninja and the Windows toolchain file, target-specific variables alone left `CMAKE_C_COMPILER` pointing to `cl.exe`. Setting `CC=clang-cl` as well in a clean build selected `clang-cl.exe` with `/O2`, SIMD and the static CRT.

**How to apply:** Follow the [source build instructions](../../docs/install.md#从源码构建) with a fresh target directory per toolchain. Run `python .github/scripts/package.py --check-jpeg target/clang-release/release` in the Clang build environment. Alternate the release test binaries and compare the same image, quality, size and RGB error. Account for the Windows GNU target change when interpreting MinGW timings. [[cargo-worktrees]]

**Recheck when:** The compiler, codec, CPU, image mix, CMake generator or release flags change.

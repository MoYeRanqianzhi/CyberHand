# 第三支宣传片续作计划

2026-12-30 · 当前为方向讨论与局部概念验证。用户先要看思路，后续明确要求及时落盘。没有锁定正式片名、时长、配音、语言和交付格式。先读[创意决定](../../docs/creative-direction.md)、[长版分镜](../../docs/storyboard.md)和[功能依据](../../docs/features.md)。

## 从哪里继续

- 独立分支 `promo-launch`。同级 `promo-video` 与 `promo-film` 提供旧素材，产品主线提供功能依据。只读参考工程。查看 `git worktree list`、本分支 `git status` 与 `git log -5`，当前文件和提交优先于本页。
- `film/reels.py` 管理片源和试片节拍，`desks.py` 生成工作画面，`geometry.py` 布置屏幕并控制镜头，`lettering.py` 准备发行页和品牌文字，`engine.py` 与 `film/gl/` 负责 GPU 渲染和合成。成片与缓存本地保留，提交源文件。旧片的发行记录见产品主线 `.agents/memory/promo-video.md`。本次没有发布、推送或打标签任务。

## 可核验的素材

- 检查 `cyberhand --version` 与 `cyberhand run --help`。本次准备使用基线源代码构建的程序跑自包含离线页面，记录漏改和修正两次结果，不连接实际报名系统。Harness 工作流另按文档校对。
- 指针测试选用 `crates/harness/src/pointer.rs` 中的 `flowing_highlights_keep_a_fixed_opaque_contact_and_translucent_facets`。在主线运行 `cargo test -p cyberhand-harness --locked --offline --release --target-dir .worktrees/promo-launch/.cache/cargo --jobs 6 flowing_highlights_keep_a_fixed_opaque_contact_and_translucent_facets`。原生依赖编译需要 Perl。核对实际运行条数，避免把零测试当成通过。

## 试片

概念工程暂用 128 BPM、60 fps。当前时钟为 28 个小节，18 个小节后进入万屏，即试片 33.75–52.50 秒，对应长版 J 段，不能把它当成长版的时码。初稿只完成万屏关键帧，前段仍是预留时间。起始关键帧联系表位于本地 `.cache/first.jpg`。可用 README 后续列出的步骤重建。

- 检查旧片画面中是否夹带假绘画或过时标题。近景屏幕内容避免重复，降低光晕，稳定远景抗锯齿。
- 查 GitHub 中文字形、地址可读性、光标和文字相交、流光填缝是否连贯、缩小后玻璃是否过曝。保留先见彩色屏幕轮廓、再见玻璃、最后落字的顺序。
- 做原创声音、音画同步和本地 MP4，解码核对帧数、声道、时长、响度与真峰值。先验证关键片段，再决定是否扩展。

## 长版

待进一步讨论的选项见[创意文档](../../docs/creative-direction.md)。下一轮优先看开场任务是否一眼读懂、协作与剪辑是否有前后结果、run 两个入口是否分清、自我开发与发布页是否可信。出片前重查分支、模态、Skydive 授权与发布页信息。整片仍待制作。

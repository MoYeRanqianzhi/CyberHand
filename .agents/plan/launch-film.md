# 第三支宣传片续作计划

历史计划，2026-12-30 已退回。以下资料只供复盘。《周五，准时开场 / Showtime on Friday》中文、英文各 165 秒，原生 UHD、HD 分发版，60 fps，器乐和拟音，无旁白。先读[制作记录](../../docs/showtime-archive.md)、[创意决定 U1–U19](../../docs/creative-direction.md)和[功能依据](../../docs/features.md)。进度倒序从本页末段阅读。首轮试片不再交付。

## 从哪里继续

- 独立分支 `promo-launch`。同级 `promo-video` 与 `promo-film` 提供旧素材，产品主线提供功能依据。只读参考工程。查看 `git worktree list`、本分支 `git status` 与 `git log -5`，当前文件和提交优先于本页。
- `film/reels.py` 管理片源和试片节拍，`desks.py` 生成工作画面，`geometry.py` 布置屏幕并控制镜头，`lettering.py` 准备发行页和品牌文字，`engine.py` 与 `film/gl/` 负责 GPU 渲染和合成。成片与缓存本地保留，提交源文件。旧片的发行记录见产品主线 `.agents/memory/promo-video.md`。本次没有发布、推送或打标签任务。

## 可核验的素材

已验证命令行两轮网页检查和主线指针定向测试。版本、命令、限制与素材位置见[排练记录](../../docs/rehearsal.md)。Harness 动态工作流仍为分镜设计。使用前核对 `cyberhand --version` 与 `cyberhand run --help`，旧安装可能不含该命令。

## 试片

首轮概念工程采用 128 BPM、60 fps。38 小节，共 71.25 秒。第 21 小节末完成人工确认。[试片镜头表](../../docs/concept-cut.md)仅用于回溯。与长版时码无关。

- 旧样片完成了原创合成音乐、声画同步与两种分辨率导出。两份本地文件均已逐帧解码，4275 帧。它们保留了错误的输入卡、旧版号、深色底和大量重复绘画，不能当作新样片发送或在发布页引用。
- 保留网页回执、定向测试和万屏几何作为技术验证。桌面、演示稿、网页、剪辑台、万屏的小画面都要重新检查素材来源。旧素材缓存会把红船带回成片。

## 静帧校对

第二轮仅做了[导演提案](../../docs/direction-review.md)和[三种画面校对](../../docs/lighting-study.md)，从 [review.html](../../review.html) 直接查看。`study/` 独立于首轮影片的渲染器。两种语言的原生编辑状态各五张，浅底开发段中英各一张，源码微距共用。对照页本机和独立副本两种模式均已验证。不要把第一轮的 `film/lettering.py`、`film/materials.py`、`film/desks.py` 或旧版 `demo/launch.html` 直接带进新版本。尤其要防止旧壁纸、版本号和假输入卡从小屏及缓存中回流。

## 长版

2026-12-30 已收到明确的完成指示，见 U18。制作目录 `launch/`，本地中间结果 `.cache/launch/`，成片 `release/`。不覆盖原有试验。目标为中文和英文各一条 165 秒长片，60 fps，原生 UHD 及 HD 分发版，48 kHz 原创音乐和音效。共享时钟为每分钟 128 拍、88 小节、9,900 帧。

1. 用第二轮的实体与灯光拍活动主视觉、玻璃光标和源码微距。制作全新双语网页，用实际 CLI 检查并取图。用产品渲染器采集每个输入状态与指针。
2. 从表格进入演示稿，再从开场片退到剪辑台。处理两次 run 的不同含义、开发与 GitHub 演示。全程用新素材，红船限一个独立窗口，不进万屏。
3. 让新镜头成为结尾的小屏。逐段校对语言、构图、色彩、动作和节拍，分别渲染，检查音视频文件、解码、时间、帧数和内容。成片来源与复现方法记录在 docs 下。

交付前保留本计划。主线其它工作不动，前两支工作树只读。不发布和推送。

## 2026-12-30 长片进度

[生产记录](../../docs/showtime-archive.md)是当前复现入口。电影使用 `launch/cut.py` 而非 `film/` 的试片时钟。已完成两版开场至 GitHub 草稿的第一轮分镜实现，包含新主线 `ec46893` 的 Ultrahand 原生扫光、0 和 0.65 秒指针对照、独立干净归档的 247 filtered out 回执。`launch/music.py` 的共享音乐已合成，拟音和总混还需跟上定剪。三维底片按 `launch/lens.py` 生成，`code` 和 `glass` 各 225 帧、`eight` 338 帧、`duet` 450 帧、`closing` 405 帧。所有帧完整前可以做有占位帧的构图校对，不允许用其导出正式视频。

下一个增量是从 GitHub 页连续后退的实拍内容屏幕群和结尾。红船只在中途绘画窗口出现，屏幕素材排除该片段。输出后逐帧检查四份成片，另从编码的 4K 原尺寸直接裁切代码、底栏、光标边缘和输入框。复查版本和主线，文档记录真实验证和剧情重演的区别。

## 长片合成进度

万屏、落版与两版音轨已实现。2026-12-30 已完成每版 6,340 个 UHD 帧的第一次输出，包括 brief、files、data、team、run、review、fix、deliver、stage、source、coding、connect 和 github。光学底片在 `.cache/launch/optical/main/`，相机严禁使用替代帧。`launch/negative.py` 中的段名和命令顺序见[生产记录](../../docs/showtime-archive.md)。脚本可按相同来源的回执续渲，改动输入后重跑相关段。时间线波形现在读取定稿后的两条独立音轨。补完 eight、glass、duet、closing 后还需渲染 intro、edit、handoff、brand、voice，再取每版正式的万屏素材和 wall。接下来测试编码，比较最终成片与源画面，逐帧解码，检查各版音画与片内表述，更新本机看片入口。

## 更新到 bc03fba 后

主线在 2026-12-30 补入持续模式。更新原生、指针、代码回执，覆盖前述 ec46893 基线。两版持续模式分别有 69 帧单圈光带，位于“只改手机底栏，再查一次”这句。Ultrahand 的三束扫光仍放在上一个复核请求里。十处无压缩对照最大色差 0。新定向测试的干净归档为 249 项过滤。两版键声与母带已更新。中英各 6,340 帧重新生成，镜头清单同前。另有 `launch/inspect_print.py`、`launch/detail.py` 和 `launch/screening.py`，需要在正式 MP4 出片后依次执行。`--bench` 和 `--mode layout` 仅用于早期验证，不能代替正式成片。每个文件是否通过以最新输出 SHA-256 对应的记录为准。

## 定剪与出片

2026-12-30 已完成并检查中文和英文各 8,325 个正式无损画面，按 `negative.py` 完成除 `voice` 和 `wall` 之外的所有段。十次原生比对误差为 0。用 `mosaic.py both` 和 `check_mosaic.py` 生成并按像素核对每版 3,552 张远近分层画面，另验中心屏与第 8774 帧。两段 Cycles 拍摄 `duet` 和 `closing` 进行中，分别 450 和 405 帧，3840 × 2160，128 样本。文件逐帧换名，可按[制作顺序](../../docs/showtime-archive.md)补完缺帧，不要让低密度预览进入正式母版。

光学底片都齐后按 `negative.py both voice`、`negative.py both wall --capacity 480` 进行。万屏素材显存用量高，先等至少一条光学渲染结束。对应场景分开续渲，两套语言都要做。`negative.py both all --verify` 和 `check_native.py --frames` 通过后再开始正式 MP4 编码和验片。音轨、封面、说明字幕和看片页已就绪，技术试压和早期浏览器检查不等于正式验收。配乐和拟音波形已进入剪辑台画面。更动时要按来源重做。

从 `launch/compare.py` 生成两套源画面对正式 4K 裁片的本地对照页。`launch/check_loupe.py` 检查实际显示像素，`launch/screening.py` 检查正片播放和切换。调用 `launch/handoff.py` 打包前须完成两次正式检查。交付链接包括原寸裁片、离线看片、两版 MP4 和发布包。保持产物本机留存，关闭计划前记下最终结果。没有对外发布、上传或推送授权。

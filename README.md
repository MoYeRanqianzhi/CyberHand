# CyberHand 0.1.0 · 一起动手 / All Hands

让 AI 直接操作电脑，也能写代码。两条锦鲤游进了剪辑台，一条语音把发布会改到晚上八点，邀请函、报名页、幻灯片和日程同时更新。Excel 报名曲线出现在会场大屏上。新店要买 40 盏蓝灯，最晚周三到货，脚本从 96 个商品页里算出哪款含运费最便宜。最后一起看 CyberHand 怎么参与自己的开发。

[![CyberHand · 一起动手](docs/frames/hands/cover-zh.jpg)](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/promo-2026-12-31)

## 下载成片 · Download the film

| 语言 · Language | 1080p | 4K | 封面 · Cover |
| --- | --- | --- | --- |
| 中文 | [1080p60](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/promo-2026-12-31/CyberHand-zh-1080p60.mp4) | [4K60](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/promo-2026-12-31/CyberHand-zh-4K60.mp4) | [JPG](docs/frames/hands/cover-zh.jpg) |
| English | [1080p60](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/promo-2026-12-31/CyberHand-en-1080p60.mp4) | [4K60](https://github.com/MoYeRanqianzhi/CyberHand/releases/download/promo-2026-12-31/CyberHand-en-4K60.mp4) | [JPG](docs/frames/hands/cover-en.jpg) |

[GitHub Release](https://github.com/MoYeRanqianzhi/CyberHand/releases/tag/promo-2026-12-31) 提供中英文各两份 MP4，时长 2 分 06.67 秒，60 fps，H.264 视频与 AAC 立体声。两版分别制作界面、文案和键入音效。下载后可直接播放。

Both editions run for 126⅔ seconds. The English cut has its own on-screen text and sound cues. Play either MP4 directly. The source project and [production notes](docs/production.md) are on this branch.

## 在本地制作

制作代码采用 [MIT 许可](LICENSE)。工程使用前两支片子中的[字体](https://github.com/MoYeRanqianzhi/CyberHand/tree/promo-2026-12-24/assets/fonts)、[CC0 乐器单音](https://github.com/MoYeRanqianzhi/CyberHand/blob/promo-2026-12-24/assets/instruments/README.md)和光学模型。产品界面取自同一仓库的指定提交。用完整克隆保留这些修订，在空目录中准备三份相邻的工作树。

```powershell
git clone --branch promo-launch --no-single-branch https://github.com/MoYeRanqianzhi/CyberHand.git promo-launch
Set-Location promo-launch
git worktree add --detach ../promo-video promo-2026-12-20
git worktree add --detach ../promo-film promo-2026-12-24
```

环境、取景、合成、音轨与验片见[复现顺序](docs/production.md#复现顺序)和 [Python 依赖](requirements.txt)。下文的离线播放器、工作样例、可编辑 Office 文件和发行包在制作时生成，GitHub Release 提供四份正片。仅观看视频无需搭建制作环境。

## 本机看片

打开 `release/index.html`。可选中文、英文、4K 或 1080p，切换时保留播放位置。两套画面分别制作，原创器乐与拟音，无人声。13 章和 43 条可选说明字幕。两版均为 **2 分 6 秒 40 帧**，60 fps。

After a local build, open `release/index.html` and choose **English**. Turn on optional captions or switch between UHD and HD without losing your place.

| 内容 | 中文 | English |
| --- | --- | --- |
| 4K · 3840 × 2160 | `release/CyberHand-zh-4K60.mp4` | `release/CyberHand-en-4K60.mp4` |
| HD · 1920 × 1080 | `release/CyberHand-zh-1080p60.mp4` | `release/CyberHand-en-1080p60.mp4` |
| 发布包 | `release/Publish/CyberHand-0.1.0-zh.zip` | `release/Publish/CyberHand-0.1.0-en.zip` |
| 工作样例 | `release/Proof/All-Hands-zh.zip` | `release/Proof/All-Hands-en.zip` |
| 笔迹回放 | `release/Proof/Koi/Twin-koi-zh.html` | `release/Proof/Koi/Twin-koi-en.html` |

**00:15** 画面退到六轨剪辑台，**00:24** 再看预览窗。**00:28** 接手发布会，**00:34** 语音改到晚上八点，**00:53** 由 Excel 制图送进 PPT。**01:06** 新店比价，**01:33** 从光标尖端进入 Rust 源码，**01:50** 从 GitHub 草稿开始最后一个长镜头。

每份发布包可单独拿走。两种尺寸的 MP4、封面、SRT 与 WebVTT 字幕、可改的发布简介、制作说明及 SHA-256 清单均为同一种语言。工作样例另包保存，解压后从 `README.md` 开始，能看笔迹、播放演示稿和开场片、复跑台灯比价、核对 Rust 测试。片内版本用 `0.1.0`。片中 GitHub 画面为草稿，影片的日期标签与软件版本相互独立。

## 发布会与图表

在播放器地址后加 `#zh-voice` 或 `#zh-chart`，可以直接定位到语音条或制图。英文入口用 `#en-voice` 或 `#en-chart`。开场从 19:00 改到 20:00，提醒推到 19:30，演示改到 20:05。场馆仍在 18:00 开放。

暂停后点「隐藏控件」可查看图表下沿的时间刻度。点击画面或「显示控件」即可恢复。章节下方可打开本语言的 15 秒制图片段、图表原图、工作簿和演示稿。英文版同样可用 **Hide controls**。

`release/Proof/Launch/zh/` 和 `release/Proof/Launch/en/` 各有一张 4416 × 2484 的 `signups.png`，对应片中第三张幻灯片。曲线从 06:00 到 17:00 共 12 个点，累计 2,480 人，末小时新增 410 人。旁边的 `signups.xlsx` 能改每小时人数和开场时间。`launch.pptx` 中有独立的原生图表数据，标出总数与增量的两个文本框可分别修改。PPT 第二页使用静帧，工作样例包的 `launch/index.html` 可播放完整 4K 开场片和原版图表。

## 看原寸与出处

`release/Proof/index.html` 的 1:1 模式按设备像素显示。两种语言各有 15 处，拖动分界线可以对比无损画面和真正从 4K MP4 解出的同一块画面。具体测量和取材记录在 `release/Proof/inspection.json`、`release/Proof/takes.json`。全套本地交付物用 `release/SHA256SUMS.txt` 核对。

输入框、语音条和指针由产品离屏绘制。语音条使用离线提示语驱动，旁边文字由影片添加。未调用麦克风或转写服务。`cyberhand run --file lamps.js` 在本地样例站实际运行，Rust 源码和回归测试输出也来自实际工程。绘画、剪辑、演示稿、键入代码、GitHub 草稿与光标群按镜头编排。活动与商品数据虚构，未登录模型或购物。屏幕数和剪辑时长不能用来评估并发数或实际耗时。

<details>
<summary>展开查看 26 张中文成片截图，含片尾</summary>

![从锦鲤的笔迹、递归剪辑台到发布会、商品、代码和片尾](docs/frames/hands/film-zh.webp)

</details>

<details>
<summary>All Hands · 26 stills from the English film, including the ending</summary>

![Painting, the nested editing suite, a live show, delivered prices, source code and the final shot](docs/frames/hands/film-en.webp)

</details>

## 制作与接续

| 想找什么 | 入口 |
| --- | --- |
| 各镜头时间、取材、复现顺序与验片结果 | [制作与复核](docs/production.md) |
| 每个功能怎样入镜、版本和演示范围 | [功能核对](docs/features.md) |
| 用户原意、取舍及已放弃的方案 | [创意与决定](docs/creative-direction.md) |
| 当前工程 | [时间表](parallel/timeline.py) · [摄影与合成](parallel/studio.py) · [抽帧图](parallel/gallery_hands.py) · [交付](parallel/publish.py) |
| 共用研究 | [原生输入](docs/native-reference.md) · [光学与玻璃](docs/lighting-study.md) |

**历史归档**　[71.25 秒试片](docs/concept-cut.md)和[改期长片](docs/showtime-archive.md)均已撤回。本机 `release/Studies/` 仅供复盘。旧版 `launch/` 仍提供部分共用组件，重新出片从本版 `parallel/` 的[制作顺序](docs/production.md#复现顺序)开始。

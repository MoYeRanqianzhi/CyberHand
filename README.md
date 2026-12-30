# CyberHand ｜ 第三支宣传片重剪中

请先看[重剪方案](.agents/plan/hands.md)和[用户反馈 U20、U21](docs/creative-direction.md)。下文为被退回的旧剪辑记录。旧版播放器归档于本机 `release/Studies/Showtime-v1/`。

## 已撤回的《周五，准时开场》

发布会从周五晚上七点改到八点。邀请函、演示稿和开场片都改好了，还有哪一处写着七点？

[第三支宣传片](docs/production.md)跟着这次临时改期，先看 CyberHand 读素材、做图表、剪片，再看 `cyberhand run` 如何从十二次核对里揪出一个漏项。发布会准时开场后，镜头回到 CyberHand 自己的 Rust 源码。

## 本机看片

双击 `release/index.html` 打开离线播放器。中文和英文画面分别制作，每条 2 分 45 秒，60 fps，原生 3840 × 2160，另有 1920 × 1080 分发版。两版使用原创器乐与拟音，无旁白。以下路径在本机完成渲染和验片后可用，大文件不提交到 Git。

| 用途 | 位置 |
| --- | --- |
| 双语播放器、12 章和可选说明字幕 | `release/index.html` |
| 中文影片 | `release/CyberHand-zh-4K60.mp4` · `release/CyberHand-zh-1080p60.mp4` |
| English · Showtime on Friday | `release/CyberHand-en-4K60.mp4` · `release/CyberHand-en-1080p60.mp4` |
| 分语言打包的影片、封面、字幕与可编辑简介 | `release/Publish/` |
| 原画面与 4K 成片逐像素对照、缩略分镜、校验结果 | `release/Proof/index.html` · `release/Proof/` · `release/SHA256SUMS.txt` |

直接跳到 **00:41** 看开场片退入剪辑台，**01:00** 看网页检查，**01:48** 看开发与回归测试，**02:26** 看最后一幕。要检查文字和光标边缘，打开原寸对照页，选 1:1 后拖动分界线。成片裁图来自解码后的 4K 视频，未放大或锐化。

发布会、演示稿、剪辑台操作、代理复核和 GitHub 草稿为剧情演示。输入框和光标由产品绘制。脚本在本机真实运行，网页、代码与定向回归测试有各自的[取材记录](docs/production.md#与产品对齐)。屏幕数量属于视觉设计。片内用 `0.1.0` 标识系列版本，没有对外发版。

<details>
<summary>展开查看 12 张中文成片截图，含结尾</summary>

![中文版从邀请函、剪辑台、手机报名页到 Rust 源码与片尾的十二个画面](docs/frames/showtime-zh.webp)

</details>

<details>
<summary>Showtime on Friday · 12 stills from the English film, including the ending</summary>

![Twelve shots from the invitation, editing suite, mobile sign-up page, Rust code and finale](docs/frames/showtime-en.webp)

</details>

以上缩略图由[分镜图生成器](launch/gallery.py)从通过检查的两条 4K 影片直接解码。运行 `python launch/gallery.py both` 可重新生成。拍摄、编码与复核使用 `launch/` 工程。

## 制作与复核

| 想找什么 | 入口 |
| --- | --- |
| 长片时间表、来源、渲染顺序和校验方法 | [长片制作记录](docs/production.md) |
| 用户反馈、确认事项和未采用的设想 | [创意与决定](docs/creative-direction.md) |
| 功能如何入镜、实现依据与版本限制 | [功能与镜头对照](docs/features.md) |
| 原生输入状态、灯光与玻璃材质的前期校对 | [静帧对照](review.html) · [输入研究](docs/native-reference.md) · [光学研究](docs/lighting-study.md) |
| 旧片比较、原始分镜和排练 | [导演提案](docs/direction-review.md) · [分镜与声音](docs/storyboard.md) · [早期实测](docs/rehearsal.md) |

[首轮 71.25 秒试片](docs/concept-cut.md)已撤回。其手绘输入框、旧版号、深色背景与反复出现的绘画样例均已弃用。文件名含 `Concept` 的旧片不进入分发包。

## 复现首轮万屏实验

以下命令只用于回查首轮几何、运镜与实测数据。旧图集中有红船和过期的版本号，请勿用作正式版本的素材。

开发环境为 Windows、Python 3.12、OpenGL 4.3、Noto Sans SC 可变字体和 Consolas。按 `requirements.txt` 准备依赖。旧工程路径默认是同级 `promo-video`、`promo-film`，也可分别通过 `CYBERHAND_INK`、`CYBERHAND_HAND` 指定。使用前者的 `release/CyberHand-4K.mp4`、`release/CyberHand.mp4` 和 `assets/Manrope.ttf`，后者的 `release/CyberHand-zh-1080p60.mp4` 和 `assets/fonts/Inter.ttf`。片源只解码视频轨。字体许可保留在各自的工程中。

```powershell
python film/reels.py
python demo/rehearse.py --cli cyberhand --stills
python film/desks.py
python film/engine.py --width 1920 --name wall
```

检查 `.cache/wall.jpg` 与 `.cache/offices.jpg`。万屏局部秒数用 `--at 0,3,6,11.4,14.2,17.6` 传入。图集包括 4 段旧片小画面、12 组来自本地核查的页面和 48 组自绘工作界面。共 13,411 块屏幕共享这些素材，每块有自己的位置、播放相位和光标运动。镜头后退时，屏幕表面的色彩和明度共同形成光标，最后由同一轮廓的玻璃接替。

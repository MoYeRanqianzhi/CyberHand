# CyberHand 第三支宣传片

**目前在重新设计。** [第二轮导演提案](docs/direction-review.md)把整场发布会和产品自身连在一起。观众跟随一项任务，从原生输入、多光标协作、剪开场片、核对手机页面，一直看到 CyberHand 参与开发自己。发布页退远，工作屏汇成流光溢彩的光标。中文、英文分别出片。

首轮 71.25 秒试片已撤回。它的输入框、海报、网页、背景和版本标注都不能沿用。旧版编码仅用于查问题。新片分镜和研究图不代表已交付成片。

**打开 [review.html](review.html) 查看双语静帧和原生控件。** 本机放大可看 4K 原图，独立检出可查看 1080p 校对图。三种构图的来源和复现方法在[第二轮静帧校对](docs/lighting-study.md)。

## 从这里继续

| 想找什么 | 入口 |
| --- | --- |
| 哪些是用户明确要求，哪些只是提案，哪些方向已经放弃 | [创意与决定](docs/creative-direction.md) |
| 每一幕干什么、观众怎么看懂、声音怎么配、超时先剪哪里 | [分镜与声音](docs/storyboard.md) |
| 首轮试片哪里有问题，打算怎么重做 | [第二轮导演提案](docs/direction-review.md) · [首轮试片存档](docs/concept-cut.md) |
| 输入条是否与现版相同，双语有没有超出可见区域 | [原生输入校对](docs/native-reference.md) |
| 每个功能如何入镜、实现依据与版本限制 | [功能与镜头对照](docs/features.md) |
| 如何复查 12 项网页检查和光标绘制测试 | [镜头排练与实测结果](docs/rehearsal.md) |
| 上次做到哪一步、如何复现、还缺什么 | [续作计划](.agents/plan/launch-film.md) · [待办](.agents/TODO.md) |

分镜时间是长版提案。工程时间是独立试片的时间，两者不能互换。后续创意有变化，先在对应文档更新决定与依据，再同步受影响的分镜和待办。

这棵独立工作树用于验证叙事、美术、配乐和结尾运镜。程序只读取提供的影片与设计素材，在本地生成动画。画面中的应用和发布操作是剧情演示。屏幕总数是美术设计，和产品的并发能力无关。

成片留在本地 `release/`，不写入 Git。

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

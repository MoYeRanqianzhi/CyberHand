# CyberHand · 一笔山河

[![青绿山水之间，一叶红帆驶过。CyberHand，让 AI 自如操作电脑。](release/Cover.jpg)](release/CyberHand.mp4?raw=true)

[观看或下载 1080p 成片](release/CyberHand.mp4?raw=true) · [4K 封面](release/Cover.jpg) · 60 秒 · 60 fps · 立体声

「你好，赛博。画幅山水吧。就用青绿。江上，再添一叶红帆。」

一枚光标勾出山脊，转过朱日，落笔成帆。第 24.8 秒，镜头退到剪辑台外。十个光标在同一条时间线上剪画面、铺音乐、调颜色。再看预览窗，它们正在剪的就是眼前这支片。

## 在本地出片

从独立的 `promo-video` 分支出片。分支内已有对白、光标和语音窗口素材，常规渲染无需主分支、Rust 工具链或语音模型。

- 本片使用 Windows、Python 3.12 和支持 OpenGL 4.3 的显卡。为五段 4K ProRes 4444 母片及中间素材预留约 25 GB。
- 让 `ffmpeg` 可从命令行调用。所用构建支持 `rgbf16le`、`prores_ks`、`prores_metadata`、`zscale`、`libx264`、AAC 和 `ebur128`。
- 系统字体需包含 `NotoSansSC-VF.ttf`、`NotoSerifSC-VF.ttf`、`consola.ttf` 和 `consolab.ttf`。工程另附 [Manrope 及其 SIL OFL 1.1 许可](assets/OFL-Manrope.txt)。

在新工作树根目录用 PowerShell 执行以下命令。

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe film/finish.py build
.\.venv\Scripts\python.exe film/finish.py uhd
.\.venv\Scripts\python.exe film/finish.py hd
.\.venv\Scripts\python.exe film/finish.py cover
.\.venv\Scripts\python.exe film/check.py .cache/CyberHand-4K.mp4 .cache/CyberHand.mp4
```

`build` 按画中画的依赖关系生成母片和混音，已有 `.cache/part1.mov` 至 `part5.mov` 中任一文件时会停止。母片齐全后可单独导出任一版本。成片和封面默认写入 `.cache/`，也可在 `uhd`、`hd` 或 `cover` 后指定新文件名。导出不会覆盖已有文件。

`check.py` 逐帧解码，核对时码、尺寸、Rec.709 标记及音视频时长，测量响度和真峰值。打开 `.cache/proofs/` 下的 `contact-*.jpg` 可以查看转场和关键画面。

## 画面与声音

- **窗口与光标**取自 [CyberHand 的固定修订](https://github.com/MoYeRanqianzhi/CyberHand/tree/e48ed1339c17a037c0129f04fb6e202b8979ed1b)。`assets/voice.mkv` 和 `assets/pointer.mkv` 将预乘 RGBA 的四个通道纵向堆放在无损灰度帧中，由 [native.py](film/native.py) 还原。只有更新原生外观或对白时才需要 [导出器](plates/export.py)。它在本地归档副本中运行 Rust 渲染器，需能读取该修订，会重新写入这些素材。
- **语音与绘画**按模型理解唤醒词、判断话轮结束的使用体验编排。语音条随对白电平起伏，画笔轨迹同时驱动墨色和笔触声。剪辑台「序影」是为本片设计的动画场景，预览窗回放本片较早的帧。
- **性能段落**刻录了 [手写 AVX2 实验中的指令](https://github.com/MoYeRanqianzhi/CyberHand/blob/ecd7d0182f1c1af4ed2bf153cb2c201dacf6b66d/crates/computer-use/src/desktop/capture/encode.rs#L47-L59)。[15 个场景、19,800 帧](https://github.com/MoYeRanqianzhi/CyberHand/blob/e48ed1339c17a037c0129f04fb6e202b8979ed1b/docs/jpeg-avx2.md#L28) 包含预热帧。对照后项目保留了 Rust AVX2 实现。
- **原声**由 [配器](film/orchestra.py)、[乐谱](film/score.py) 和 [拟音与混音](film/sound.py) 合成。中文对白使用 [Kokoro v1.1-zh](https://huggingface.co/hexgrad/Kokoro-82M-v1.1-zh)（Apache-2.0）在本地生成，工程仅包含对白音频。

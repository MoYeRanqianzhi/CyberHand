# 给 AI 一双手

[![一束白光穿过玻璃光标，散成十色光标。给 AI 一双手。](release/cover-zh.jpg)](release/CyberHand-zh-1080p60.mp4?raw=true)

CyberHand 的发布片，中文和英文各一版，85 秒，1080p60，立体声。

[中文版](release/CyberHand-zh-1080p60.mp4?raw=true)　[English](release/CyberHand-en-1080p60.mp4?raw=true)　[中文封面](release/cover-zh.jpg)　[English cover](release/cover-en.jpg)

一枚普通光标自己动了起来，改写了眼前的标题，然后变成玻璃。全片讲的就是这枚光标，它是 AI 的手。

中英两版共用镜头和配乐，文案各写各的，界面、键盘输入和说话的节奏也分别制作。

## 在本地出片

需要 Windows、Python 3.12、支持 OpenGL 4.3 和 OptiX 的 NVIDIA 显卡、[Blender 5.3](https://www.blender.org/) 和 Chrome。为中间帧预留约 20 GB。字体、乐器单音和画作都在分支里。

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
$env:BLENDER = "C:\Program Files\Blender Foundation\Blender 5.3\blender.exe"
.\.venv\Scripts\python.exe film/make.py
```

`make.py` 依次渲染每个镜头、写出配乐、合成两种语言的 1080p 和 4K 成片，最后逐帧校验。4K 版体积大，不提交到仓库，只留在本地的 `release/`。中断后重新运行会接着渲染，已有的帧不会重做，所以改动镜头后要先删掉 `.cache/render/` 下对应的文件夹。只看一个镜头时用 `film/shoot.py`。

```powershell
.\.venv\Scripts\python.exe film/shoot.py prism any --at 20,100     # 两张静帧
.\.venv\Scripts\python.exe film/shoot.py swarm zh --rough          # 动态小样
.\.venv\Scripts\python.exe film/shoot.py swarm zh --contact        # 列出光标插进物体的地方
.\.venv\Scripts\python.exe film/cut.py zh --proof --shots swarm    # 带配乐和字幕的样片
```

## 画面与声音

时长、节拍和镜头顺序都在 [plan.py](film/plan.py)，文案在 [words.py](film/words.py)。120 BPM、60 fps，一拍正好 30 帧，所以剪切、点击和鼓点能落在同一帧上。

- **玻璃光标**的轮廓取自产品的 `pointer.rs`，由 [model.py](film/model.py) 吹成实体，在 Cycles 里渲染。地上的彩色光斑由 [caustic.py](film/caustic.py) 逐个光子追踪，每个光子有自己的波长。
- **界面**是用 [HTML](film/ui) 写的示意程序，由 Chrome 截成贴图。[crew.py](film/prep/crew.py) 记着谁在哪一帧点了哪里，光标、界面和声音都读这张表。
- **落日画作**是 Agent 通过 `cyberhand use` 逐笔画的，原图见主仓库的 `docs/paint-demo.png`。片中按图层重演了绘制过程。
- **配乐**由 [score.py](film/score.py) 写成。主题只有五个音，对应五根手指，分光时扩成十个音。众手协作时，每次点击都会弹出那枚光标自己的音。乐器单音来自 [CC0 音色库](assets/instruments/README.md)，玻璃、鼠标和键盘的声音由 [band.py](film/band.py) 合成。

## 片中的说法从哪里来

| 片中 | 依据 |
| --- | --- |
| 20 毫秒，看清一整屏 | 主仓库 README“性能实测”。Windows 双屏，长连接截取 2560 × 1600 主屏的中位耗时为 20.38 毫秒，含 JPEG 编码和写盘。画面底部有同样的注释。 |
| 我们连汇编都亲手写 | 主仓库的 `docs/jpeg-avx2.md` 记录了手写 AVX2 与 Rust 的逐帧对比。发布版保留了 Rust 版，片中写下的 `vpcmpeqd` 是这段热点循环编译后的指令。 |
| 一个文件，21.6 MB | v0.1.0-alpha.8 的 Windows x64 CLI，21,576,704 字节。语音浮窗属于单独的 Harness，没有放进玻璃块。 |
| Claude Code、Codex、Gemini CLI、OpenCode | 都用真实客户端验证过。片中只写名字，不代表这些项目为 CyberHand 背书。 |

## 许可

代码采用 [MIT 许可](LICENSE)。Inter 和 Noto Sans SC 采用 SIL OFL 1.1，许可文本在 [assets/fonts](assets/fonts)。手写指令的字形来自 Hershey 字体，由 A. V. Hershey 在美国国家标准局制作，经 James Hurt 整理发布。

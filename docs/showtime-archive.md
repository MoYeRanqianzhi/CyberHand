# 历史剪辑《周五，准时开场》

> 这支 165 秒长片已撤回。下列时钟、取材目录、命令和检查结果只供复盘。当前重剪使用 [parallel/](../parallel/) 及[新版制作记录](production.md)。历史播放器在本机 `release/Studies/Showtime-v1/`。

2026-12-30 制作记录。双语长版用 [continuity.py](../launch/continuity.py) 的整数帧表协调分镜、节拍、光学片段和编码。中文和英文各有 9,900 帧。两版都以 48 kHz、128 BPM、88 小节为基准，每格 800 个音频采样。片中发布会、邀请函、报名人数、线上会场、编辑操作和 GitHub 草稿是剧情。真实代码、产品控件、网页检查和测试回执分别记录。

## 剪辑表

| 起始秒数 | 工作与镜头 |
| --- | --- |
| 0 | 待发邀请仍是七点。交代改到八点的任务。 |
| 9.38 | 从图片、录音和参考视频确定发布资料。 |
| 22.50 | 读取报名数字，选区成图，送进演示稿。多光标接手自己的工作。 |
| 41.25 | 镜头越过玻璃带，直到两圈连成数字 8。 |
| 46.88 | 从开场影片退到剪辑台。观众看见同一段素材在时间线上修改。 |
| 60 | 终端查三页四种宽度，找到手机底栏漏改。 |
| 76.88 | 把回执作为附件交给 Harness，指明只复核冲突。 |
| 86.25 | 修改一项移动版资料，原脚本再跑一次。 |
| 93.75 | 检查结果，复看交付物，人确认开场。 |
| 110.63 | 光标尖端与源文件，接开发和回归测试。 |
| 125.63 | 开发 CyberHand，也用 CyberHand。 |
| 129.38 | 独立入口与模型扩展，接 GitHub 发布草稿。 |
| 146.25 | 从 GitHub 页面退入屏幕群，最后由屏幕还原一枚光标。 |

## 取材记录

- [开发镜头](../launch/lens.py)沿用[灯光研究](lighting-study.md)的实体、接光面、实际源文件纹理和焦散。新镜头在三维场景里改变视点、光圈和焦距。两条 225 帧插镜分别拍光标尖端和开发标题。拍摄对象不动时，投到纸面的光线与观察角度无关。
- [开场影片](../launch/loop.py)用一根有厚度的闭合玻璃带。内层透光片、外壳和金属丝分开建模。镜头从侧面折光转到正面数字 8。活动网页使用该镜头的第 62 与 337 帧，按 0 起算。
- [原生取景](../launch/native_take.py)只在 `.cache/` 内的固定产品快照里追加测试。已在 2026-12-30 运行 10 组 [编辑器输入](../launch/native_editor.rs)，每种语言 1,032 帧。最长文案的光标位置为 340 与 344.4 个逻辑像素。引导与发起任务不同，本片重开输入并附加 `run.json`，提交按钮为 Send。每条均以产品状态机转为 Stop。 [指针测试](../launch/native_pointer.rs)渲染 303 个玻璃指针时刻和 60 个原生标签与按压组合。离屏取景不占用操作者桌面，未登录或请求模型。
- [双语活动站](../launch/site/event.html)用本地服务器生成日程、入场券与报名页。只有报名页在手机上采用独立时间。 [同一份脚本](../launch/site/check-launch.js)用 CyberHand 内置浏览器操作运行四次。各轮均读回 12 项，前后分别通过 11、12 项。英文读到 `7 PM`，中文读到 `19:00`。 [取图程序](../launch/site/rehearse.py)核对唯一错误、可见范围和像素尺寸。手机视口宽 390 CSS 像素，以五倍密度取图；其余三种视口以两倍密度取图。每次都保存原始运行回执。
- 片内版本写 `0.1.0`。最早的灯光静帧与代码贴图来自 `9448ab8`。原生输入与指针第一次取景来自 `ec46893`，新加入的持续模式已在 `bc03fba` 补拍。网页检查二进制为 `0.1.0-alpha.18`。这些技术标记不进成片。 [定向回归测试](rehearsal.md)与[功能依据](features.md)单独记录。影片不代表该版本已经发布，也没有录下创作本段历史源码的过程。

## 制作顺序

### 矢量与取景密度

影片字形从字体轮廓按构图重新栅格化。产品输入和网站文字分别由产品、浏览器绘制，不能把取图当作可以无限放大的矢量。手机底栏用 [closeups.js](../launch/site/closeups.js) 按 390 CSS 像素宽重新取景，比例为 8，覆盖底部 294 个逻辑像素，输出 3120 × 2352。桌面版局部为 5000 × 4400。中英修复前后均核对网页文字及其 CSS 位置。该步骤单独执行，不重复计算 12 项结果。镜头在手机页面上需要更近时使用单独的取景文件。阅读时避免景深扫过关键信息和过早的运动模糊。

### 生成素材

准备工作沿用[静帧依赖](lighting-study.md)，保留产生的光子图和 `desk-print.png`。两版旧工程只读。在 `promo-launch` 根目录运行下列命令。光学片段按帧写入 `.cache/launch/optical/main/`，续拍会跳过已有帧，改机位或材质后改用新的目录。所有中间数据和发布文件留在本地。

需要本地支持 `run` 的产品 CLI 与 Rust 构建环境。网页脚本默认读取 `.cache/cargo/release/cyberhand.exe`。这里将单张绘画取样与早期工程的片源池分开，只调用取图函数。后续的音频波形需要 Windows 的 Huihui 和 Zira 语音。预览和编码使用含 zscale、libx264 与 AAC 的 FFmpeg，验片还需 ffprobe。

```powershell
python -c "import sys; sys.path.insert(0, 'film'); import reels; reels.boat()"
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- code --samples 128
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- glass --samples 128
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- eight --samples 128
python launch/native_take.py
python launch/native_take.py --verify
python launch/site/rehearse.py --cli .cache/cargo/release/cyberhand.exe
```

### 对照版本和更新后的实测

- 输入框与指针最终取景采用 `bc03fba4c996c884cc58136eea52d50ffcfcab73`，完整修订号不进正片。原静帧基线 `9448ab8` 保持可查。用[测试](../launch/native_editor.rs)在复核时触发一次 Ultrahand 开启后的三束扫光。修改请求上则用持续模式开启后的单圈光带。两条动效各 69 帧、1.15 秒，且每种语言分别运行。持续模式需支持的模型。Ultrahand 鼓励主代理分派工作，不保证工具、并发度或时长。参见产品的 `docs/harness.md`。拍摄期间没有接听通话、访问账号或联系模型。
- 比对 `9448ab8`、`ec46893` 和 `bc03fba` 中的 `crates/harness/src/pointer.rs`，三份源码逐字节相同。实现微距的绘制贴图仍来自原版。用 [test_take.py](../launch/test_take.py) 启动一份没有任何摄影测例的归档，运行片中所见的 `cargo test -p cyberhand-harness --release --lib flowing_highlights`。2026-12-30 在 `bc03fba` 实测一项通过，零失败，过滤 249 项。旧镜头里 `ec46893` 的 247 项过滤数已经作废。拍摄的断言就是文件第 187 行，前两次取样在第 184、185 行。现有测试检查 6 个缩放比例。额外的 32 倍取景为 2048 × 2048。左侧显示初始样本，右侧从零到 0.65 秒逐帧运行。40 次取景的像素内容互不相同，接触点 RGBA 均为 `[245, 255, 255, 255]`，首尾之间有 256,805 个像素变化。不能据此反推历史作者或者商业性能。
- 从 [live_check.py](../launch/site/live_check.py) 运行片中的短命令 `cyberhand run --file check-launch.js`。本地回环固定端口 49316，没有额外参数，四次结果和带取图参数的版本逐项相等。网页、底栏、时间文字和修复字段在 [inspect_site.py](../launch/inspect_site.py) 从同次取景读取。[review.js](../launch/site/review.js) 是按主模型 `workflow` 接口编写的分派示例，未提交给真实模型。画面把 `run.json` 明确交给 Harness。单独使用 CLI 的脚本没有工作流工具。
- 下载地址只在 GitHub 发布草稿重演中自然露出，短版本字样由 `continuity.PRODUCT` 决定。Skydive 登录依据 `c5c80fd:README.md`，画面保留预览与授权标识。千问全双工和 DeepSeek 服务各自出现，避免把两种能力当成一个模型的默认配置。

### 影片里的材料与音乐

[邀请函和媒体资料](../launch/arrival.py)与[表格、演示稿](../launch/sheets.py)均为本片设计。[任务材料](../launch/briefing.json)提供两版文字与同一列报名数据，最终总数为 2,480。录音画面来自本机[合成计时参考](../launch/guide.ps1)的实际包络。它只用于排画面，不混进音轨。协作大厅为 245 条动态光标路径安排了不同的起飞时刻和落点，屏幕外的路径也计入设计数量。红船只在 [relay.py](../launch/relay.py) 的独立画板出现，允许区间是 `2130 < n < 2215`，不在其他素材池中。画作来源为 `promo-video` 正片约 24.68 秒的完成态，原图单独保存在本机 `.cache/sail.png`。

[剪辑台](../launch/suite.py)的缩略图、字幕入点、播放头和监视器对齐同一组 Cycles 素材。先删掉 42 帧空白，再对齐音轨，改动时间并回放。[原始音乐](../launch/music.py)与[声源](../launch/resonance.py)没有引用现成曲目、录音和乐器样本。开场片的立体声波形每 200 个采样取一次峰值，每个视频帧对应四个波形像素。舞台和桌面各自采用不同的光照模型。模型互联一段使用 [29 根动态玻璃棱柱](../launch/duet.py)，独立光带沿着收拢的弧线传递。

补充复现命令如下。短命令回放只访问本机端口。静帧校对器支持 `--lang both`、任意帧号和区间，正式取景必须加 `--master` 以拒绝替代帧。

```powershell
./launch/guide.ps1
python launch/test_take.py
python launch/site/live_check.py
python launch/site/check_scripts.py
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- duet --width 3840 --samples 128
python launch/proof.py 135 496 1606 3062 4501 4776 7301 7489 8530 --lang both --master
```

### 与产品对齐

两种脚本的证据不同。2026-12-30 的[复跑](../launch/site/check_scripts.py)从 `bc03fba` 的未修改归档构建 `cyberhand 0.1.0-alpha.19`，用长片的原始活动页与移动文案再执行片中命令，四份结果与 `alpha.18` 拍摄时一致。中英版各检查修复前、修复后两次，每轮 12 个页面和尺寸组合。其余浏览器工具调用数可以不同，统计的是页面组合。正式播放器和原尺寸对照测试使用 `.cache/cli-audit/release/cyberhand.exe`。

第二步把原封不动的 [review.js](../launch/site/review.js) 交给同一修订的 `Script::with_workflows`。只在临时归档里加[测试宿主](../launch/site/verify_workflow.rs)，调用边界使用固定回执。用四份真实报告里的 `issues` 作输入。中英各查三条路径。唯一异常引起初核、复核各一次，空列表没有分派，初核失败时保留失败结果并跳过复核。共六种情况通过，实际启动模型和代理的次数为零。测试只验证脚本执行、参数、分流和汇总，无法证明真实模型会给出哪种回答。这一测例与片中的 Rust 光标测试在两个独立归档中编译，过滤项互不影响。

[输入区域校验](../launch/check_native.py)独立按产品的显示空间预乘和整数舍入规则，将每条原生读回帧叠在 3,120 × 640 的桌面区域上。取静止的第 451、4670、5075、6321 和 6547 帧。检查范围包含文本、插入点、边缘透明度、阴影和附件。到达和离开的移动镜头有摄影快门。两种入口并排出现时，窗口随版式缩小，透明边缘使用它下方那一刻的真实合成结果。

### 拟音与音乐

[短弓、鼓膜和气柱](../launch/section.py)负责协作、排错与拉远的不同节奏。[拟音](../launch/soundstage.py)用机械接触、受力玻璃、摩擦和移动声源，[混录](../launch/dub.py)按手的路径和产品输入记录定位。共用音效轨有 1,038 个事件，另有两套本地化按键。剪辑台上的两条波形分别取自乐曲和共用音效。退到剪辑界面时先收窄配乐的声场，再让切点、移动和播放键留在近处。全片使用原创器乐与拟音，无旁白。

### 万屏与落版

从同一语言的 4K 无损帧选 [64 段工作镜头](../launch/mosaic.py)，另为紧邻中心的 8 块屏幕取较高分辨率。GitHub 草稿在第 8774 帧，直接成为第 8775 帧的中心屏。每块屏幕在独立的空间位置上播放，13,411 块屏幕复用这批素材。屏幕数是导演设定的视觉规模。它不表示同一时刻实际运行的代理数。屏幕的几何轮廓与最后的[三维光标](../launch/lockup.py)共享角尺寸。第 9495 帧起，一道光从尖端移向柄部，把仍可见的边界融进 Cycles 渲染的玻璃实体。最后才出现 CyberHand 与各版的副标。

### 无损渲染顺序

`launch/negative.py` 仅使用正式机位。原生 3840 × 2160、每秒 60 帧，单张输出为 PNG。三维光学摄影有自己的快门。外围镜头运动时以最多 15 次子采样积分，停稳的输入区在一比一位置按原生像素取样。每段记录来源与文件校验值。以命令行里的 Python 和 Blender 指向前述环境为例。

```powershell
python study/light.py --closing --pose-only --photons 192000000
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- closing --width 3840 --samples 128
python launch/dub.py music
python launch/dub.py
python launch/negative.py both before-wall
python launch/check_native.py --frames
python launch/mosaic.py both
python launch/check_mosaic.py
python launch/negative.py both wall
python launch/negative.py both all --verify
```

`launch/proof.py` 的低分辨率构图检查必须单独用 `launch/mosaic.py both --proof` 生成素材。正式出片时完全跳过这套构图素材。

[万屏取材校验](../launch/check_mosaic.py)逐一读回小屏数组，按时间独立定位每一张 UHD 底片，再做同尺寸采样和逐像素比对。两版各用到 2,925 张底片，生成 64 × 48 格远屏和 8 × 60 格近屏。2026-12-30 的两次检查各有 3,552 格吻合，均未落在绘画窗口所在的区间。中心屏分别与本版第 8774 帧的全部 RGB 像素一致。每个屏幕的位置唯一，64 段拍摄内容都分配到了投影面。

### 母带与压缩

先将乐曲、拟音和两种键声分开保存。单独执行 `python launch/dub.py mix` 能重做两套浮点母带，保留剪辑台中已经对齐的源波形。第一次试压发现 147.58 和 155.05 秒两处瞬态经过 AAC 编解码后接近满幅，尽管原始母带的真峰值只有 −1.68 dBTP。[编码试听](../launch/codec_preview.py)每次都用发行参数试压完整的母带，补偿编码延时后按四倍过采样找峰，在局部用左右联动的平滑包络回调增益。每次回到浮点信号调整，最终编码也从浮点母带开始。2026-12-30 加入持续模式的环绕声效后，两版试压积分响度均为 −14.2 LUFS，中文真峰值 −1.3 dBTP，英文 −1.4 dBTP。交付时再从各 MP4 独立测量。

用 [七秒测试条](../launch/deliver.py)的七种连续运动比较 H.264 编码。在 [quality.py](../launch/quality.py) 内先把负片转换成与输出一致的 BT.709、限幅、左侧色度取样的 4:2:0，再比对亮度。原版中文 4K 试压中，`print` 档的输入框一秒亮度 SSIM 为 0.999686。换用新版控件后重测，整条测试片的中文和英文 4K 平均码率各为 49.90 和 49.39 Mb/s，平均亮度 SSIM 各为 0.997581 和 0.997583。测试条只用于选择参数，剪接顺序及声音都与长片不同。

两种语言各自从 UHD 负片用 `libx264` 的 `slower` 预设直出。4K60 用 CRF 8.75，1080p60 用 CRF 11.5。1080 版在颜色转换时用 Spline36 缩小。MP4 的元数据放在文件头，AAC 双声道目标 320 kb/s。

### 封面和离线看片页

[独立封面曝光](../launch/cover.py)以开发标题镜头第 56 帧的机位重拍。快门关闭，7680 × 4320，最高 384 采样，16 位色深。先在线性尺寸上将四个相邻像素合成一个，再排[双语标题](../launch/artwork.py)。两份封面各有 4K PNG 和 1080p JPEG。图标取自同次原生指针取景。保持万屏的揭晓留到片尾。

[章节与说明字幕](../launch/story.json)按画面逐帧定时，共 12 章、42 条说明，两条影片都没有常驻双语字幕。[生成器](../launch/package.py)检查字速、断行、顺序、时长和文件名。[离线播放器](../launch/watch.html)把字幕和章节嵌在本地文件里，直接双击 `release/index.html` 即可。`#en` 可直接打开英文。切换语言、清晰度时沿用进度和字幕偏好。首次播放后交给浏览器原生控制条。

### 编码、检查和交付顺序

先完成无损渲染及全部 SHA-256 验证。以下命令仍在本分支根目录运行，`--cpu` 可按需要换成同一套 Cycles 的 GPU 设备。执行 `launch/handoff.py` 会重建简介草稿。在 `release/Publish/` 改过的文案请先另存。

```powershell
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/cover.py -- --cpu
python launch/artwork.py
python launch/package.py
python launch/deliver.py both
python launch/inspect_print.py both
python launch/detail.py both
python launch/compare.py
python launch/check_loupe.py --cli .cache/cli-audit/release/cyberhand.exe
python launch/screening.py --cli .cache/cli-audit/release/cyberhand.exe
python launch/handoff.py
```

1. [交付编码器](../launch/deliver.py)在覆盖同名影片前核对源帧记录、流信息、起始时刻、轨道时长、语言、码流配置和文件头。四条影片分别编码。
2. [逐帧验片](../launch/inspect_print.py)核对每个显示时间戳、亮度、异常停顿和跳变，再将整个 MP4 解码与等密度的片源比对。音频测量来自文件本身，比较两种语言的母带，可发现音轨错用和时间偏移。运行记录留在 `.cache/launch/inspection/`。
3. [原尺寸取样](../launch/detail.py)先从正式 UHD 影片按时间戳定位，整帧还原 BT.709，再从 RGB 裁出原生输入、手机底栏、光标、Rust 代码、持续模式和小屏。四格图中每一格的像素与独立裁片相同。只有另附的分镜图缩小到每格 640 × 360。`frames.json` 记录源片散列、坐标和 RGB 散列，帧号从 0 起。
4. [本机浏览器验收](../launch/screening.py)为 CyberHand 启动一个只提供指定文件的回环服务器，按需读取字节。运行[检查脚本](../launch/player/check-player.js)，同时覆盖 1440、820、390、320 像素四种宽度。此步骤需要能运行 `cyberhand run` 的 CLI。可以用 `--cli` 指定路径。普通观看无需服务器、CLI、模型或网络。
5. [分发包](../launch/handoff.py)限制使用明确列出的当期影片、字幕、封面和简介，分别写 ZIP，逐项读回校验。技术样片、缓存、真实工作目录、账号和屏幕检查图片都不进入 ZIP。校验清单见 `release/SHA256SUMS.txt`。工程不上传任何文件。
6. 同步用[取材汇总程序](../launch/evidence.py)核对上述脚本、指针、干净归档回归测试、输入框和屏幕图集。结果在 `release/Proof/takes.json`，供本地剪辑与技术复核使用。单独运行 `python launch/evidence.py` 可以在影片编码前复核这些内容。

### 查看 4K 压缩效果

打开 `release/Proof/index.html`，从输入框、手机底栏、Rust 代码、光标、持续模式和屏幕群中选一处。默认按设备像素显示，白线左边为原始合成，右边为 MP4 解码结果。拖动白线可在同一处反复对照，拖动画面或点击小图可移动。分开看时可用方向键移动，Home 和 End 到两端。适应窗口会缩放整幅图。另有 2×、4× 两档，按整数复制像素。链接尾部可用 `#en/pointer` 或 `#zh/rust` 直接打开指定语言的细节。

[对照生成器](../launch/compare.py)不重新绘制控件。它分别校验无损帧回执、成片 SHA-256 和解码 RGB 记录，从相同坐标取同样大小的图。[本地对照页](../launch/loupe.html)可离线使用。浏览器可能把画布两条边各自对齐到设备像素，因而与宽度单独取整差一像素，足以让整个画布变软。页面读取实际像素尺寸，并在没有该信息时用两端分别取整的差值。

[实际显示检查](../launch/check_loupe.py)通过 [CyberHand 脚本](../launch/player/check-loupe.js) 在 1440、820、390 和 320 逻辑像素宽的视口中运行，设备像素比分别为 1、1.25、3 和 1。每种视口按两种语言分别比对所有原图和解码图的可见区域。另从浏览器输出的截图定位数字笔画，比较 144 × 144 的区域与解码图，检查网页显示时有没有重新插值。截图对解码裁片的检查仅限这些环境，不能替代对影片压缩失真的检查。

### 检查笔画与边缘

整帧有大片平滑背景，平均分数很容易掩盖细字损失。打包时[单独计算](../launch/compare.py)两条 4K 成片每处裁片的边缘变化。按 BT.709 系数把原画和解码后的 RGB 换算到 0 至 255 的亮度刻度。取原画上与右方或下方相邻像素相差至少 32 级的位置，在两张图上分别计算这些位置的平均绝对亮度差。只用原画决定位置，即使成片里某条笔画消失也会计入。误差统计保留原本的明暗方向，另列出反转或消失的次数。结果见 `release/Proof/inspection.json` 中的 `edge_comparison`。

例如中文第 451 帧的输入框裁片有 38,445 对这样的相邻像素。平均亮度差由原画的 95.052 变为成片的 94.973。第 7165 帧有彩色语法高亮的 Rust 代码由 84.540 变为 83.701。这里只统计对应位置的对比度，不能据此给整支影片的清晰度打百分制分数。4:2:0 还降低了颜色信息的采样密度，彩色字边可在原寸对照页分别检查。

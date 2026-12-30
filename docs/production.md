# 一起动手 · All Hands

这是一支为第一次接触 CyberHand 的观众制作的产品片。四条请求分别交付作品、会场大屏、选品报价和一项代码回归测试。发布会占 17.5 秒。上一剪以改期贯穿的方案已撤回，见[历史记录](showtime-archive.md)。具体功能与模型边界见[功能核对](features.md)。原始诉求与取舍见[创意表](creative-direction.md)。

影片取景始于 2026-12-30，正式制作延续至 2026-12-31。两版画面、输入、操作名牌、内嵌文字、键声、片末标题与可选字幕均分别制作。无旁白。每版 **6,400 帧**，以 60 fps 放映，时长 1 分 46 秒 40 帧。文件中的精确时长为 106 又 2/3 秒。4K 为 3840 × 2160，HD 为 1920 × 1080。片中版本固定写作 `0.1.0`。

## 剪辑表

[时间表](../parallel/timeline.py)使用从 0 开始的整数帧。下表的时间码为分、秒、帧。每一项持续到下一项开始前。音乐为 144 BPM，每拍 25 帧，每小节 100 帧。

| 首帧 | 时间码 | 动作与转场 |
| ---: | --- | --- |
| 0 | 00:00:00 | 镜头经过 173 枚玻璃光标，品牌出现。 |
| 100 | 00:01:40 | 原生输入要求画两条锦鲤并剪进影片。 |
| 250 | 00:04:10 | 朱、青两条鱼从色块到鳍、鳞、眼，带出涟漪和纸面。 |
| 900 | 00:15:00 | 从完成的画退到剪辑台，贴着拖动中的片段横穿时间线，经过调色轮。 |
| 约 1300 | 00:21:40 | 多组光标协作，预览播放刚才的剪辑画面。穿过四层预览。 |
| 1700 | 00:28:20 | 新工作从发布会资料包开始，显示 Ultrahand 激活动效。 |
| 1850 | 00:30:50 | `read` 查看灯光图、会议录音与开场参考视频。 |
| 2050 | 00:34:10 | 按 Skill 里的要求做宽屏演示稿，经 MCP 获取示例报名数。 |
| 2175 | 00:36:15 | 选取 A1:C13，累计人数生成折线图，拖入演示稿第三页。 |
| 2400 | 00:40:00 | 光标从图表散开。讲稿、混音、剪辑、灯光等工作台同时亮起。 |
| 2625 | 00:43:45 | 舞台先播放开场画面，再亮出 2,480 人的图表。 |
| 2750 | 00:45:50 | 新店要 40 盏蓝色台灯，最晚周三到。 |
| 2900 | 00:48:20 | `cyberhand run --file lamps.js` 和实际脚本中的连续代码行。 |
| 3050 | 00:50:50 | 96 个页面筛出 12 款蓝灯、6 款足量、3 款能按时到。 |
| 3250 | 00:54:10 | 查看三家商品页中的运费，加入对比。 |
| 3475 | 00:57:55 | 云朵总计 6,440 元，优于单价最低的合格款褶影。 |
| 3650 | 01:00:50 | 同一需求分开演示 CLI 与 Harness 两种入口。 |
| 3800 | 01:03:20 | DeepSeek API、千问全双工语音和需授权的 Skydive 登录预览。 |
| 4225 | 01:10:25 | 开启持续模式，检查光标、补回归测试。 |
| 4375 | 01:12:55 | 从玻璃尖端找到 Rust 画落点的语句。 |
| 4500 | 01:15:00 | 代码、断言、两个光标样本和运行输出。 |
| 4950 | 01:22:30 | 在明亮玻璃背景上落字“开发 CyberHand，也用 CyberHand。” |
| 5125 | 01:25:25 | 在 GitHub 草稿中露出仓库地址和 `0.1.0`。 |
| 5400 | 01:30:00 | 从同一画面后退，周围的屏幕分别播放前面做过的工作。 |
| 6000 | 01:40:00 | 重拍上看到整枚彩色光标，屏幕逐渐融成玻璃。 |
| 6173 | 01:42:53 | 接入完整的玻璃实体彩光镜头，收至品牌与“给 AI 一双手”。 |

## 与产品对齐

### 输入与桌面

[原生输入测例](../parallel/inputs.py)和[场景取景](../parallel/rooms.py)对 `bc03fba4c996c884cc58136eea52d50ffcfcab73` 的独立源码归档添加测试入口，调用 Harness 的排字、控件、光效、指针与状态机。未手绘输入框。使用正式镜头的背景重新采样玻璃。画画、发布会、买灯、开发各 150 帧，两种语言共 1,200 帧。通过产品动作回读确认从语音按钮、提交到停止的状态变化。发布会带附件并开启 Ultrahand，开发开启持续模式，激活动画均持续 69 帧。另有 38 种角色的 228 张名牌与按压状态。

[逐帧比对](../parallel/register.py)将预乘 RGBA 和背景独立合成，对照实际未压缩影片。8 条输入各取相对第 27–84 帧，按左上角 (360, 802) 和 3120 × 640 像素窗口检查，共 464 帧，最大通道差值为 0。这个结果限于上述区域和机位。屏幕上的操作是原生离屏绘制与动画结合，不能据此推断连上了模型或完成了真实桌面会话。

### 作品与剪辑

[双鲤](../parallel/koi.py)使用 [7,340 条笔迹](../parallel/strokes.py)、534,237 个采样点、1,083,154 个顶点。画布、颜料与压力由着色器按进度重绘。微距时按正在看的部分重新取样。离线[互动页](../parallel/atelier.py)直接带着同一份几何数据，能拖动进度、切换图层、保存画面。CyberHand 的浏览器操作实际运行过回放和图层检查。红船没有进入这次正片、屏幕池和海报。

[剪辑台](../parallel/editdesk.py)的 9600 × 5400 基础界面覆盖多次横移和推进。媒体条引用 46 张无损画面，波形来自配乐、打击和音效三条实际分轨。[编排](../parallel/conductor.py)为 20 枚主光标和 33 枚辅助光标安排轨道、控制柄和动作，完整协作状态持续 180 帧。交付前复查七次拖放和标题、叠化轨道在帧间的间距。预览读取已完成的较早底片。时间码引用链最深十次，穿出镜头时[投影四层预览](../parallel/rushes.py)并直接映射下一桌面的 4K 素材。两种语言在 899→900、1699→1700 的最大通道差值均为 1。

### 发布会与本地目录

[资料包](../parallel/launch-kit.json)提供累计数、合成参考录音的文字和示例 Skill。图、音、视频的演示分别用了光学参考图、[合成朗读](../parallel/guide.ps1)的 22.05 kHz 真实波形和 150 帧开场动画。合成声音没有混入正片或样例的开场片。90 片玻璃组成的[灯光装置](../parallel/pavilion.py)在三维空间展开。 [舞台](../parallel/stagecraft.py)用 317 条路线表现合作，包含离开视野的光标。交付包额外提供可本地播放的 HTML 演示稿，用同一组四页画面和完整 2.5 秒 4K 开场片，附报名数据和规范。

[灯具目录](../parallel/shop/catalog.py)在回环地址提供本片虚构的 96 个商品页。每语保存 96 张 1280 × 820 真网页画面。每个入围商品都按 390 × 844 CSS 像素、7 倍密度取加入对比前后的两张图。对实际执行的 [lamps.js](../parallel/shop/lamps.js) 返回值，另从商品清单独立复算。云朵 158 × 40 + 120 = 6,440。褶影 149 × 40 + 780 = 6,740。月环 171 × 40 + 60 = 6,900。表格由程序按实跑结果另存。商品与活动均不涉及真实交易。

两种语言的[工作样例](../parallel/workshop.py)按 ZIP 交付。用 [check_workshop.py](../parallel/check_workshop.py) 分别解压，运行独立浏览器，验证演示稿 1→2→播放→3→4→1，再从 96 个页面读取商品数据。拍摄时曾带取图参数，复跑时也按片中原样在默认端口执行短命令。各次 `result` 一致。整个过程使用 CyberHand 自己的浏览器能力。演示稿和画室可以单独打开。重跑商品目录需要本地 Python 与 CyberHand CLI，详见包内说明。

### Rust 与模型

[开发镜头](../parallel/developer.py)和[原始定向测试](../launch/test_take.py)使用 `crates/harness/src/pointer.rs` 的实际代码。微距纹理从原始取景版本 `9448ab8` 读取第 117–131 行。第 124 行绘制落点，第 184、185 行分别取样，第 187 行比较最后一个样本。文件与 `bc03fba`、`33b0146` 的内容逐字节相同。源文件 SHA-256 为 `5ff3c8888178f0075bbdcab7ba8e2fc6ddcbfa1ae0a791204e030eef92c48d6b`。产品直接渲染了 40 帧 2048 × 2048 的指针样本，初始时刻与 0.65 秒的尖端位置相同。

片中的命令 `cargo test -p cyberhand-harness --release --lib flowing_highlights` 在不含拍摄测例的 `bc03fba` 独立归档实跑。1 项通过，0 项失败，249 项被过滤。源码编辑过程和 GitHub 草稿为演绎，没有向远端写入。登录和通话均未连接外部账号或模型，需授权的预览明确标记。产品更新后的核对及限制见[功能表](features.md)。

### 片尾与声音

GitHub 草稿第 5399 帧原样进入中央屏。周围 8 屏分属不同工作。其余屏幕从[64 段工作](../parallel/bank.py)选取，在 13,411 个三维屏幕上错开时间和颜色。每种语言从 2,922 个不同源时刻提取 3,552 张纹理，分别为 64 × 48 和 8 × 60。[检查程序](../parallel/check_bank.py)从对应无损源逐张缩小并核对像素、语言和相机中心。该设计复用动态素材。第 6040 帧开始按 1:1 的时间关系接入玻璃尾片，镜头与着色器共用轮廓。片尾的 86 帧留给静止品牌字样。

[配乐](../parallel/score.py)有 64 小节，使用[程序合成与本地 CC0 乐器单音](../parallel/timbre.py)。单音许可与原始文件名在 `promo-film/assets/instruments/README.md`。没有使用参考广告的音乐、旋律或视频。[拟音](../parallel/dubmix.py)按笔触压力、轨道落位、光标到达、浏览器点击、两语键入拍点和片尾回拉安排。每帧对应 800 个立体声采样，每版共 5,120,000 个，48 kHz 浮点母带，综合约 −14.1 LUFS。正式片另从 AAC 解码复测。

## 查看 4K 压缩效果

离线看片入口为 `release/index.html`。需要检查线条时打开 `release/Proof/index.html`，选“1:1”，拖动分界线或平移。每种语言有 12 组同位置裁片。左右分别来自实际合成后的无损底片和 MP4 精确显示时间解码的画面。不会用新画的字体或独立素材代替压缩前的像素。

矢量路径和字体轮廓可以按相机密度重新绘制。视频里固定为有限像素。产品 UI、网页、三维光学素材、景深、按快门积分的运动模糊、4:2:0 色度采样以及观看时的缩放都会影响细节。1:1 只保证裁片与设备像素对应。360 像素宽的整片预览和原尺寸局部效果应分开看。

| 帧号 | 对照位置 | 帧号 | 对照位置 |
| ---: | --- | ---: | --- |
| 184 | 产品输入 | 3006 | 实际脚本 |
| 701 | 眼睛与纸纹 | 3349 | 商品页和运费 |
| 1062 | 拖动素材和轨道 | 4309 | 持续模式 |
| 1551 | 剪辑台里的预览 | 4705 | 回归测试语句 |
| 2487 | 多光标分工 | 4801 | 两个点击尖端 |
| 2721 | 舞台图表 | 6001 | 彩色屏幕边界 |

[编码](../parallel/deliver_hands.py)对两种尺寸都直接读取无损原帧，用 zscale 转 BT.709、左侧色度位置、有限范围，H.264 High、YUV 4:2:0，逐行恒定 60 fps。音轨为 48 kHz 双声道 AAC，目标 320 kb/s。两种清晰度按同一语言的母带独立压制。

[成片检查](../parallel/screen_print.py)检查每帧时间戳、视频长度、静帧、黑场、异常跳变、首尾差异，再次解码并与同样缩放、色彩变换的底片逐帧计算亮度 SSIM 和 PSNR。分别把 AAC 与两种原始母带对齐，验证语言、同步和音频连续性。每个语言版本的 4K、HD 解码 PCM 应有相同的哈希。数值用于追查错帧和压缩，不能代替看画面。

[原寸观察](../parallel/inspect_crops.py)单独统计高对比边缘。[实机浏览器检查](../parallel/test_loupe.py)在 1440、820、390、320 像素宽视口检查 1:1 显示和对照。另用[播放器试验](../parallel/test_player.py)操作播放、跳转、切换语言、切换清晰度、字幕和全屏。播放器的说明字幕默认关闭，内嵌在文件里，SRT、VTT 也各自提供。所有页面、影片和样例均存本机，验证时仅在回环地址提供内容。

## 复现顺序

从本工作树根目录执行。`parallel/` 是本版，`launch/` 保留共用摄影机、图形和取景组件。不能把旧版的 `launch/negative.py`、`launch/deliver.py` 或 `launch/handoff.py` 当作本版入口。命令按素材依赖排序。中间文件在 `.cache/hands/`，候选交付目录为 `.cache/hands/delivery/`。使用较旧缓存时先查清素材和指纹变化。光学脚本会跳过已有文件，改过的镜头请另选新目录拍摄再核对。

本次使用 Windows、RTX 5070 Ti、Blender 5.3.1 Cycles、Python 3.12、支持 OpenGL 4.3 的 ModernGL、Pillow、NumPy、SciPy、OpenCV、PyAV、SoundFile 和 pyloudnorm。FFmpeg 需要 libx264、zscale、ebur128、AAC，另需 ffprobe。独立产品用仓库锁文件及本地 Rust 构建环境，原生取景需要对应的系统字体和可用 GPU。参考语音需 Windows 的 Huihui、Zira。摄影机与工具读取 `promo-video` 和 `promo-film` 同级工作树，也可用 `CYBERHAND_INK` 和 `CYBERHAND_HAND` 指向它们。大文件只留本机。

### 共用光学和产品取景

按[灯光研究](lighting-study.md)先生成光子图、`desk-print.png` 及源码纹理。`code`、`glass`、`duet`、`closing` 复用取景。`eight` 只需第 31 帧的局部折光作输入背景。下列命令可重新生成这些底片。当前 CLI 取景文件是 `.cache/cli-audit/release/cyberhand.exe`，来自 `bc03fba` 未加拍摄测例的归档。要从头生成，可用旧[独立构建验证](../launch/site/check_scripts.py)的 Cargo 参数在 `.cache/production-<完整修订号>.zip` 的干净副本执行 `cargo build --release --locked --offline -p cyberhand-cli --bin cyberhand`，指定 `CARGO_TARGET_DIR` 为该工作树的绝对 `.cache/cli-audit` 路径。运行 `inputs.py` 后有这份归档。切勿从加入拍摄测例的工程读取测试过滤数。

```powershell
python study/light.py --closing --pose-only --photons 192000000
foreach ($shot in "code","glass","eight","duet","closing") {
    blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- $shot --width 3840 --samples 128
}
python parallel/inputs.py
python parallel/inputs.py --verify
python launch/test_take.py
python parallel/developer.py main
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/shop/window.py -- window
python parallel/rooms.py
```

### 本轮光学、绘画、网页和音轨

为蓝色款单拍 2560 像素方图，其他颜色至少 1664 像素。先渲染下列 12 个型号，第二次利用已存在的型号跳过逻辑。网页摄影保留 96 张实际使用的图片指纹。海报从独立的 5760 × 3240 光学原图分别排中英文，不使用故事里的画。

```powershell
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/shop/lighting.py -- catalog --models 0,8,16,24,32,40,48,56,64,72,80,88 --width 2560
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/shop/lighting.py -- catalog --width 1664
python parallel/shop/catalog.py
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/prism.py -- open --samples 160
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/pavilion.py -- iris --samples 164
blender --background --factory-startup -noaudio --python-exit-code 1 --python parallel/keylight.py -- orbit --samples 384
python parallel/keyart.py
python parallel/pigment.py --density 3 649
python parallel/atelier.py
./parallel/guide.ps1
python parallel/score.py
python parallel/dubmix.py
```

### 从无损底片到发行文件

每一步检查成功再继续。`editdesk.py` 要等被剪的画面和三条分轨到齐。`bank.py` 要等所有主体镜头到齐。屏幕取景前先运行 `check_bank.py` 写入两语独立验证。不能用 `--layout`、`--proof` 或 `--bench` 生成发行素材。

```powershell
python parallel/expose.py both open paint water show buy build
python parallel/expose.py both run crawl compare quote two models macro rust made release
python parallel/expose.py both read guide desk burst stage --capacity 1450
python parallel/register.py
python parallel/editdesk.py both
python parallel/expose.py both cut --capacity 1540
python parallel/check_edit.py
python parallel/bank.py both
python parallel/check_bank.py
python parallel/expose.py both wall --capacity 480
python parallel/expose.py both all --verify
python parallel/workshop.py
python parallel/check_workshop.py
python parallel/recheck_product.py 33b0146
python parallel/deliver_hands.py both
python parallel/screen_print.py both
python parallel/details.py both
python parallel/inspect_crops.py
python parallel/test_loupe.py
python parallel/companion.py
python parallel/test_player.py
python parallel/publish.py
python parallel/install_print.py --install
python parallel/install_print.py --verify
```

[更新入口](../parallel/install_print.py)会先验候选文件，复制后核对哈希，再保留完整旧目录并切换本机 `release/`。双语发行包与样例包各自独立。`release/Studies/` 属于试验和历史归档，不参与发行校验。保留发布包内与交付目录两份 SHA-256 清单。这里的“发行”只指制作文件，脚本不会上传、发消息、写入仓库发布页或推送标签。

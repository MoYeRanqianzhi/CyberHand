# 第二轮静帧校对

从[本地对照页](../review.html)开始。三个构图、五张 4K 图，用于判断方向。未重剪视频，没有用静帧代替运动、剪点、动态玻璃或配乐验收。首轮问题与后续拍法见[导演提案](direction-review.md)。

| 画面 | 本地原图，位于 `release/Studies/` | 可以判断什么 |
| --- | --- | --- |
| 原生输入条 | `harness-zh.png`、`harness-en.png` | 现版玻璃、控件、真实文案长度与高光位置。另有十张[状态样本](native-reference.md)。 |
| 开发自己 | `development-zh.png`、`development-en.png` | 保留首轮截图里的台词，检查浅底、光标厚度、投影、折光和双语排字。该构图用于对照，不要求正片停在一页标语上。 |
| 光标尖端 | `contact.png` | 同一枚立体道具进入源码。实际 `pointer.rs` 第 124 行与周围行印在接光面上。箭头轮廓对准 `[0, 0]`，下方的字经玻璃折射。两版共用。此图为转场研究，代码编辑仍须用真实工程拍摄。 |

## 怎样取舍

首组玻璃无色透明，缩小时浅底吞掉了尖端。第二组加入彩色透光层，桌面上的粗光带同时压到了提示文字。第三组把光带移出阅读区，调整光标转角与透明边缘，让内层显出青蓝与紫色。当前对照页采用第三组。首轮英文输入末端到达 383.2，精简到 344.4 个逻辑像素后与中文更接近。位置由产品排版器报告。

- [灯光准备](../study/light.py)生成反射用的线性 HDR 环境，按实体姿态对两处焦散各追踪 1.92 亿条入射样本。沿用同级 `promo-film` 的光标实体数据与光子追踪器，灯位、材料、透光层、纸面与取景重新设计。
- [三维场景](../study/optics.py)使用 Cycles 直接渲染 3840 × 2160。静帧的采样上限为 640 或 768，开启自适应采样与降噪。桌面曲面和光标有实际厚度，纸面接光采用单独求出的近似焦散。主光标和实机小光标的用法分开，立体道具不代替桌面真实指针。
- [输入校对](../study/native.py)在三维桌面图上截取窗口所在像素区，交给产品玻璃材质和排版系统。[排版程序](../study/boards.py)逐像素比对输入区域，避免校色和文字叠加误伤产品控件。只有开发标题单独排字。
- [对照页测试](../study/check_review.py)启动仅开放本页与图像的回环服务，用本机 CLI 执行 [CyberHand 脚本](../study/check-review.js)。2026-12-30 已在 1440、1280、820、390、320 五种窗口宽度检查无横向溢出，十个输入状态可切换，八张历史参考图可读。中、英各三个放大操作在本机均读出 3840 × 2160，模拟不带本地目录的副本时均读出 1920 × 1080。

## 复现

在 `promo-launch` 根目录执行。除[试片依赖](../requirements.txt)外，灯光计算需要 Python 的 OpenEXR 模块。检查所用版本为 3.5.5。实测为 Windows、Blender 5.3.1、OptiX、NVIDIA RTX 5070 Ti。原生控件需要产品的 Rust 构建环境、系统字体和 GPU。使用同级 `promo-film` 的 `film/stage/kit.py`、`film/caustic.py`、`.cache/mesh/pointer.npz`、`.cache/mesh/core.npz`。晶体几何如缺失，可在该片的独立副本中按其依赖运行 `film/model.py`。源片和字体路径沿用 [README](../README.md) 中的约定。

```powershell
python study/light.py --photons 192000000
python study/light.py --code --pose-only --photons 192000000
blender --background --factory-startup -noaudio --python-exit-code 1 --python study/optics.py -- glass --width 3840 --samples 640 --tag print
blender --background --factory-startup -noaudio --python-exit-code 1 --python study/optics.py -- desk --width 3840 --samples 640 --tag print
blender --background --factory-startup -noaudio --python-exit-code 1 --python study/optics.py -- code --width 3840 --samples 768 --tag print
python study/native.py --desktop .cache/optics/desk-print.png --y .51 --folder .cache/ui-print
python study/boards.py
python study/check_review.py --cli cyberhand
python study/check_review.py --cli cyberhand --portable
```

原图与测试回执均只保留在本地。`docs/frames/` 随方案提交，直接打开 `review.html` 可看。历史对照图单独保留，只有在需要从两版旧片和首轮试片再取样时才用 `study/boards.py --references`。普通重建不会把撤回的试片重新推到首页。

# 周五，准时开场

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
- 片内版本写 `0.1.0`。实际取景基线为 `9448ab8`，命令行测试二进制为 `0.1.0-alpha.18`，这些技术标记不进成片。 [定向回归测试](rehearsal.md)与[功能依据](features.md)单独记录。影片不代表该版本已经发布，也没有录下创作本段历史源码的过程。

## 制作顺序

### 矢量与取景密度

影片字形从字体轮廓按构图重新栅格化。产品输入和网站文字分别由产品、浏览器绘制，不能把取图当作可以无限放大的矢量。手机底栏用 [closeups.js](../launch/site/closeups.js) 按 390 CSS 像素宽重新取景，比例为 8，覆盖底部 294 个逻辑像素，输出 3120 × 2352。桌面版局部为 5000 × 4400。中英修复前后均核对网页文字及其 CSS 位置。该步骤单独执行，不重复计算 12 项结果。镜头在手机页面上需要更近时使用单独的取景文件。阅读时避免景深扫过关键信息和过早的运动模糊。

### 生成素材

准备工作沿用[静帧依赖](lighting-study.md)，保留产生的光子图和 `desk-print.png`。两版旧工程只读。在 `promo-launch` 根目录运行下列命令。光学片段按帧写入 `.cache/launch/optical/main/`，续拍会跳过已有帧，改机位或材质后改用新的目录。所有中间数据和发布文件留在本地。

```powershell
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- code --samples 128
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- glass --samples 128
blender --background --factory-startup -noaudio --python-exit-code 1 --python launch/lens.py -- eight --samples 128
python launch/native_take.py
python launch/native_take.py --verify
python launch/site/rehearse.py --cli .cache/cargo/release/cyberhand.exe
```

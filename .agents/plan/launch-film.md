# 《给 AI 一双手》双语发布片

用户在 2026-12-24 要求另建分支，做一支比《一笔山河》更精美、更像苹果和谷歌发布片的宣传片，突出产品特点，最终交付中文和英文两个版本。

## 主张

一枚会自己动的光标，就是 AI 的手。全片只围绕“手”展开，两种语言各写各的双关，不逐字对译。

- 白场像产品摄影棚，黑场像剧院。玻璃指针始终是主角，轮廓取自 `crates/harness/src/pointer.rs`。
- 每个镜头只讲一件事，只配一句话。数字和能力都能在主仓库 README 找到出处。
- 纯器乐。鼠标点击和按键声就是节拍，双击 Esc 时全场静音。
- 文案不用中点作分隔符。

## 分镜

120 BPM，一拍 30 帧，一小节 120 帧，60 fps。时长 85 秒。顺序和长度以 `film/plan.py` 为准，文案以 `film/words.py` 为准。

| 镜头 | 小节 | 画面 | 中文 | English |
| --- | --- | --- | --- | --- |
| page | 0–4 | 白纸上的普通光标自己选中并改写标题，随后苏醒成玻璃 | 没有人在动这个光标。→ AI 在动这个光标。 | No one is moving this cursor. → AI is moving this cursor. |
| macro | 4–6 | 玻璃与彩色焦散的四个微距 | | |
| title | 6–8 | 指针掠过，字标随光显影 | 给 AI 一双手。 | Give AI a hand. |
| see | 8–12 | 光幕扫过桌面，界面逐层浮起，亮出角色和名称 | 20 毫秒，看清一整屏。/ 每个控件，都叫得出名字。 | Sees your whole screen in 20 ms. / Knows every control by name. |
| click drag type draw | 12–16 | 四个触感特写，一小节一个 | 点。拖。写。画。 | Click. Drag. Type. Draw. |
| paint | 16–18 | 《湖畔落日》逐笔完成 | 这幅画，是它一笔一笔画的。 | It painted this. Stroke by stroke. |
| ask | 18–22 | 两枚键帽按下，玻璃浮窗凝成，声波起伏 | 按下 Alt + X。/ 说出来就行。 | Press Alt + X. / Just say it. |
| prism | 22–24 | 白光穿过指针，散成十色光标 | 一句话，许多双手。 | Many hands make light work. |
| swarm | 24–28 | 十枚光标在六个窗口里同时布置发布会 | | |
| esc | 28–31 | 两次按键，全场凝固，镜头绕行 | 双击 Esc，全部停下。/ 一切，你说了算。 | Double-tap Esc. Everything stops. / You always have the last word. |
| done | 31–33 | 时间继续，窗口收拢，十手合一，结果卡落定 | 发布会已就绪 | Friday's launch is ready |
| craft | 33–36 | 指针用光写下一行汇编，再把前面的一切收进一块玻璃 | 为了快，我们连汇编都亲手写。/ 一个文件，装下全部。 | For speed, we even write assembly by hand. / One file. Everything inside. |
| agents | 36–38 | 四个 Agent 的名字逐个得到一只手 | 你常用的 Agent，现在都有手了。 | The agents you use. Now with hands. |
| end | 38–42.5 | 从玻璃微距拉到字标、主张和网址 | 开源，今天就能用。 | Open source. Available now. |

## 依据

- 20.38 毫秒取自 README“性能实测”。Windows 双屏，长连接截取 2560 × 1600 主屏的中位耗时，含 JPEG 编码和写盘。画面底部要有这条注释。
- 《湖畔落日》取自 `docs/paint-demo.png`，由 Agent 通过 `cyberhand use` 逐笔绘制。
- v0.1.0-alpha.8 的 Windows x64 CLI 为 21.6 MB，单个可执行文件。
- Claude Code、Codex、Gemini CLI、OpenCode 都已用真实客户端验证，见主仓库 `.agents/plan/agent-integration.md`。
- 语音唤醒由用户自备的模型服务完成，片中只表现“说出来”，不写成内置识别。

## 制作方式

Blender 5.3 Cycles 渲染三维镜头，输出场景线性 EXR。`film/caustic.py` 逐帧追踪玻璃焦散。标题由 `film/typeset.py` 排版。调色、合成、配乐和成片都用 Python 完成。

## 进度

2026-12-24 第一遍正式帧已渲完，并合成了两种语言的 1080p 先行版。按原尺寸检查后，对玻璃模型、macro 的纸面颜色、ask 里玻璃泡的路线、craft 的键帽和 esc 字幕时机做了修正，有玻璃特写的镜头正在重渲，包括 page 第 360 帧之后、macro、click、drag、type、draw、ask、prism、craft 和 end。其余镜头里光标很小，新旧模型看不出差别，沿用第一遍的帧。剩下的步骤：

1. 重渲完成后，删掉 macro 第 60 到 119 帧再渲一次，那一段要用更多光子。
2. 运行 `film/cover.py` 重做封面，先删掉 `.cache/cover/`。
3. 运行 `film/cut.py zh`、`film/cut.py en`，再用 `film/check.py` 逐帧校验。
4. 看一遍成片，按需要局部重渲。改一处要重做什么，见 [film-rebuild](../memory/film-rebuild.md)。
5. 等用户反馈。成片交付后删除本计划，结论留在 `.agents/memory/`。

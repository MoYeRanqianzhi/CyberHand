# 两个能复查的镜头

本页以下内容记录早期排练，保留当时的修订、命令和过滤数。旧版的网页和测试结果见[旧剪辑记录](showtime-archive.md#对照版本和更新后的实测)。新片从[新版记录](production.md)开始。

## 一条命令检查十二处时间

在[分镜 E 和 G](storyboard.md)中，日程页、确认页、报名页各用四种窗口尺寸实际打开一次。每轮由同一个 [check-launch.js](../demo/check-launch.js) 运行，读取当前排版里可见的时间，返回检查数、符合数和待复核的项。终端短命令为 `cyberhand run --file check-launch.js`，对应默认本机排练端口。下方复现脚本自动开临时端口，通过 `--args` 传入地址。

| 窗口尺寸 | 日程 | 确认 | 报名 |
| --- | --- | --- | --- |
| 1920 × 1080 | 20:00 | 20:00 | 20:00 |
| 1366 × 768 | 20:00 | 20:00 | 20:00 |
| 820 × 1180 | 20:00 | 20:00 | 20:00 |
| 390 × 844 | 20:00 | 20:00 | **19:00 → 20:00** |

2026-12-30 在 Windows 上分别使用本地 `cyberhand 0.1.0-alpha.17` 和由主线 `9448ab8` 构建的 release 版 `0.1.0-alpha.18` 完成两轮。两版均为首轮 11/12，修正后 12/12。首轮 `issues` 唯一一项为 `signup`、宽度 `390`、发现 `19:00`、期望 `20:00`。两轮脚本回执的 `status` 都是 `ok`。脚本正常完成和页面都符合要求分别展示。试片采用后者生成的 24 张页面截图。统计对象是十二种页面与视口组合，未测真实设备性能或同时并发数。

[排练页](../demo/launch.html)由同一个模板生成。报名页窄屏时用独立底栏替换宽屏时间。两轮之间只改模板数据里的底栏时间。[排练程序](../demo/rehearse.py)负责提供限于本机的三页和一张图片、调用 CyberHand、验证 JSON 和图片尺寸。所有读网页、变更视口和截图都由 CyberHand 完成。测试不连接真实报名系统、模型或账号。若尚无红船缓存，测试会用纯色底图。

```powershell
# 在 promo-launch 根目录，Python 环境需有 Pillow，CLI 需支持 run。
python demo/rehearse.py --cli cyberhand --stills
```

每次为两轮生成独立目录。读取 `.cache/last-run.txt` 取得最近一次通过验证的目录名。打开其中的 `proof.json`、`before/receipt.json`、`after/receipt.json` 和对应的 24 张 PNG。检查脚本没有在两轮之间改写。正式片如要展示 Harness 工作流，需另做验证。本次离线试跑只证明命令行部分。

## 光在动，落点不动

主线 `9448ab8` 的 `crates/harness/src/pointer.rs`，绘制实现可追溯至 `09d6ae6`。先放大一枚光标，接着在源码中找到最后写入尖端像素的 `blend([0, 0], rgba(PEARL, 1.));`。让观众看到两帧高光不同，尖端坐标和颜色仍相同。以测试代码中已有的 `assert_eq!(a.last(), b.last());` 收尾。

在**产品主线**执行以下命令。2026-12-30 已用独立构建目录、离线依赖和 release 配置运行，定向库测试 **1 条通过、0 条失败、243 条被过滤**。其余测试入口匹配 0 条。可复核的范围是该指针绘制测试，未验证整套产品，也没有向源码提交改动。

```powershell
cargo test -p cyberhand-harness --locked --offline --release --target-dir .worktrees/promo-launch/.cache/cargo --jobs 6 flowing_highlights_keep_a_fixed_opaque_contact_and_translucent_facets
```

画面演绎可以重现写下这段代码和审阅测试的过程。不能把这次测试描述为某个 GitHub 版本的自动发版记录。片中的发布页与测试画面属于不同时间的素材。

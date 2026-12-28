# 性能实测与测试指南

> 权，然后知轻重；度，然后知长短。
> ——《孟子》

本页收录 CyberHand 的实测数据、测量口径和复测命令，以及自动化与实机测试的运行方法。每组数据都对应具体的构建、机器和桌面：实机与虚拟桌面的分辨率和画面内容各不相同，请在同一平台内比较不同的调用方式，不要据此推算其他机器上的表现。要点摘要见 README 的[性能一览](../README.md#性能一览)。

- [测量方法](#测量方法)
- [直接控制与常驻服务](#直接控制与常驻服务)
- [向外部 Agent 返回截图](#向外部-agent-返回截图)
- [脚本与长会话](#脚本与长会话)
- [内置 Agent 的本地开销](#内置-agent-的本地开销)
- [Wayland 直接控制](#wayland-直接控制)
- [X11 输入](#x11-输入)
- [JPEG 编码](#jpeg-编码)
- [专项对照](#专项对照)
- [复测命令](#复测命令)
- [自动化与实机测试](#自动化与实机测试)

## 测量方法

下列口径适用于本页的大部分数据，各节另有说明时以各节为准。

- **统计口径**　表格中斜杠前后分别为 P50 和 P95，未注明单位时为毫秒。多数测试先单独记录首次调用，再连续采样 24、40、50 或 64 次；JPEG 编码则先预热 4 帧，再采样 40 帧。
- **交错对照**　比较不同版本时，按“旧、新、新、旧”和“新、旧、旧、新”的顺序交错运行，三个版本则按 ABC、CBA、CAB、BAC 的顺序。每版通常测 4 组，再取各组 P50、P95 和 CPU 时间的中位数。
- **处理器绑定**　Linux 上的任务查找和 X11 输入对照把测试进程和服务限定在逻辑处理器 0、2、4、6，Windows 的 JPEG 分段编码测试限定在 0、2、4、6、8、10。其余测试是否绑定处理器，见各节说明。
- **CPU 与内存**　CPU 时间取自进程计数器，精度有限。“低于计时器分辨率”和“未测到增长”只说明增量小于计数单位，不能据此推算功耗。工作集和 RSS 在各节注明的时刻读取；多个进程的工作集相加时可能重复计算共享页，各进程的峰值分别记录，不能直接相加。
- **计时范围**　所有数据都不含在线模型推理，也不含宿主向模型发送请求的时间。是否包含进程启动、JPEG 编码、IPC 或写盘，见各节说明。
- **测试机**　直接控制与 JPEG 编译器对照使用同一台 Core i7-13650HX，分别在 Windows 和同机 WSL 2 中的 Debian 12 上运行；直接控制的 Windows 测试使用实机双屏，Linux 测试使用 1280×800 Xvfb。Wayland 数据来自 Core i7-14650HX 上的 Arch Linux 和 Sway 1.12 无头输出。其他各节注明各自的显示环境。
- **构建**　数据均来自 Release 构建，版本对照以提交哈希区分新旧版本。测量单次进程之前，请先排除动态库搜索路径的干扰，见[复测命令](#复测命令)。

## 直接控制与常驻服务

本节比较三种调用方式：前两种每次新建 CLI 进程，区别在于是否交给常驻服务执行；第三种通过 `use connect` 复用长连接。用法见[单次执行与常驻服务](desktop-control.md#单次执行与常驻服务)和[高频长连接](desktop-control.md#高频长连接)。

测试使用 `04e07ab` 的 x86-64 Release 构建，原生 JPEG 由 Clang 编译，SIMD 代码由 NASM 汇编。两个平台使用同一台 Core i7-13650HX 机器：

| 平台 | 工具链 | 显示 |
| --- | --- | --- |
| Windows | Rust 1.100.0、clang-cl 18.1.8 | 主屏 2560×1600，副屏 2560×1440，副屏原点为 `[-2560, 160]` |
| Linux，同机 WSL 2 中的 Debian 12 | Rust 1.98.1、Clang 14.0.6 | 1280×800 Xvfb |

实机与虚拟桌面的分辨率和画面内容不同，请在各平台内部比较调用方式。

**测量方式**　表中斜杠前为 P50、后为 P95，单位为毫秒。每组先单独计时首次调用，再采样 24 次。前两种方式每次新建 CLI 进程，Windows 的数据包含 `CREATE_NO_WINDOW` 的启动开销。指针查询不创建任务，其余动作使用同一任务。光标默认为名称模式，另测了禁用光标和重复显示相同动作摘要两种情况。截图包括 JPEG 编码和临时文件写入，局部截图取主屏左上角。`wait 0` 不额外等待。鼠标移动只在隔离桌面上交替移动一个像素。

| 平台和动作 | 单次进程 | 常驻服务 + 新进程 | 常驻服务 + 长连接 |
| --- | ---: | ---: | ---: |
| Windows，`wait 0`，禁用光标 | 59.055 / 67.698 | 48.970 / 53.555 | 2.442 / 3.766 |
| Windows，`wait 0`，默认光标 | 74.936 / 86.429 | 48.194 / 50.383 | 1.453 / 2.642 |
| Windows，查询指针 | 43.990 / 46.470 | 44.719 / 49.059 | 0.083 / 0.212 |
| Windows，整屏截图 | 111.096 / 125.834 | 69.461 / 102.600 | 20.378 / 47.184 |
| Windows，320×200 局部截图 | 83.488 / 93.389 | 61.279 / 74.340 | 11.885 / 24.193 |
| Windows，`wait 0`，动作摘要 | 79.309 / 89.890 | 55.184 / 60.433 | 1.655 / 2.455 |
| Linux，`wait 0`，禁用光标 | 2.130 / 4.309 | 1.652 / 2.072 | 0.486 / 0.652 |
| Linux，`wait 0`，默认光标 | 3.073 / 3.966 | 1.927 / 2.279 | 0.620 / 0.855 |
| Linux，查询指针 | 1.593 / 1.981 | 1.299 / 1.534 | 0.190 / 0.230 |
| Linux，整屏截图 | 7.170 / 12.899 | 3.100 / 4.290 | 1.301 / 2.290 |
| Linux，320×200 局部截图 | 3.605 / 4.116 | 2.113 / 2.540 | 0.773 / 1.202 |
| Linux，移动鼠标 | 3.184 / 4.493 | 2.240 / 2.535 | 0.735 / 1.054 |
| Linux，`wait 0`，动作摘要 | 3.070 / 3.381 | 2.246 / 3.347 | 0.604 / 0.745 |

高频操作建议复用 `use connect`。只需确认局部变化时，用 `screenshot --region` 减少读取和编码的像素。Windows 连续截取大图时，若画面持续变化，会尝试使用 DXGI；静止画面、驱动初始化和没有新呈现的请求仍可能走 GDI，整屏耗时受桌面活动影响。

### 首张截图与资源占用

下表前两列分别是空白配置下单次启动和长连接上的首张整屏截图耗时，长连接此前已执行过等待和指针查询。CPU 时间取随后 24 次长连接整屏截图的增量，活动内存取末次响应后的工作集，两者都包含服务及其采集进程，不含客户端和测试程序。各进程的工作集相加时可能重复计算共享页；峰值按末次响应后各进程的计数器分别记录，不能直接相加。

| 平台 | 单次首次 ms | 长连接首次 ms | 24 次 CPU ms | 活动内存 MiB | 服务峰值 MiB | 采集子进程峰值 MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows | 291.724 | 80.758 | 281.250 | 106.36 | 18.17 | 104.33 |
| Linux | 44.250 | 2.856 | 20.000 | 13.98 | 14.79 | 无 |

### 光标压力测试

压力测试在指针、名称和中文摘要三种光标样式之间切换 500 次。随后保持连接，等待 1 秒后观察 10 秒；再断开连接，等待 3 秒后继续观察 10 秒。这轮测试中，两个平台在两段观察期内都未测到服务 CPU 时间增长。Windows 上的 `input_changed` 记录观察期开始和结束时的系统输入时间戳是否不同。CPU 计数器有精度限制，不能据此推算功耗。

| 平台 | 压测前后句柄或文件描述符 | 保持连接 MiB | 断开后 MiB | 断开后线程 |
| --- | ---: | ---: | ---: | ---: |
| Windows | 201 → 195 | 17.10 | 14.64 | 6 |
| Linux | 18 → 17 | 10.44 | 10.02 | 1 |

### 补充复测

**WSL 2**　在同机 WSL 2 中用 `6c65d0d` 单独复测，并移除测试进程继承的构建库搜索路径。首次整屏截图耗时 17.765 毫秒。单次进程整屏的 P50 和 P95 为 12.232 和 13.320 毫秒，长连接为 3.150 和 4.103 毫秒。长连接截图组的服务 CPU 时间合计 40 毫秒，工作集为 13.24 MiB。两段空闲观察期内均未测到 CPU 时间增长，断开后工作集为 9.30 MiB。

**Windows 整屏波动**　Windows 整屏截图的延迟波动较大。用 `1e8240f` 在相同的双屏上独立测了两轮，每轮 24 次：

| 轮次 | 长连接整屏 P50 / P95 ms | 进程组 CPU ms | 保持连接 10 秒内的服务 CPU 增量 ms |
| --- | ---: | ---: | ---: |
| 第一轮 | 41.429 / 47.447 | 578.125 | 15.625 |
| 第二轮 | 17.586 / 46.111 | 343.750 | 0 |

断开连接后，两轮的服务 CPU 增量均为 0。另一次 `04e07ab` 测试期间，系统 CPU 占用曾达 100%，长连接整屏的 P50 和 P95 为 18.983 和 70.528 毫秒，保持连接的 10 秒内服务 CPU 时间增加了 1,500 毫秒。那一轮没有记录输入活动，这次增长的原因尚未确定。本节前面的表格选用负载较低的复测，两段观察期内的输入时间戳均未变化。

**采集新鲜度**　单独运行 `tests/windows_capture.py`，用三轮共 72 帧黑白交替的色块核对画面新鲜度。主屏奇数尺寸裁剪、副屏实际指针下的像素和跨屏相同尺寸裁剪均通过。每轮切屏都复用同一采集进程，逐帧采样的进程组工作集最高为 101.76 MiB。停止截图 1 秒后已无采集子进程；最后一轮停止截图后的第 1、3、13 秒，主服务工作集均为 13.37 MiB，私有驻留量为 1.34 MiB。

<details>
<summary>Windows 采集进程与读屏方式的早期对照</summary>

**主服务内存与冷启动**　经过 500 次光标压测和空闲观察后，主服务工作集从 `a828a29` 的 36.51 MiB 降至 `e0129a7` 的 14.71 MiB。另在同一桌面按旧、新、新、旧的顺序交错测试，每个版本冷启动 12 次。服务启动的中位耗时从 132.22 降至 95.62 毫秒，单次整屏截图从 166.84 降至 149.96 毫秒，单次 320×200 截图从 126.70 降至 117.09 毫秒；刚启动服务后再通过新 CLI 请求第一张整屏截图，耗时则从 156.05 增至 170.59 毫秒。

**长连接整屏截图**　每组跳过首次请求后测 24 次。默认光标下，旧版两组的 P50 为 49.38、48.72 毫秒，新版为 47.12、46.88 毫秒；P95 则从 58.90、56.05 增至 68.62、61.40 毫秒。两组的进程 CPU 时间从 578、672 降至 500、344 毫秒。禁用光标时，P50 从 45.05、49.46 降至 39.89、38.37 毫秒。

**内存构成**　在上述默认光标对照中，连续截图结束时，进程组工作集由约 61 MiB 增至约 91 MiB。停止截图 1.25 秒后，新版的采集进程已经退出，主服务从旧版的约 38 MiB 降至约 16.5 MiB；旧版另有约 7.4 MiB 的控制台宿主。两版主服务的私有驻留量都约为 2.6 至 3.1 MiB，下降主要来自共享桌面映射。单独运行 `tests/windows_capture.py` 时，三轮逐帧采样的进程组工作集最高为 115.91 MiB；最后一轮停止截图 1、3、13 秒后，主服务工作集均为 14.02 MiB，私有驻留量为 2.29 MiB。

**读屏方式**　单独测量 Windows 核心库读取 2560×1600 原始画面的耗时，每组 40 帧。GDI 的 P50 和 P95 为 47.147 和 57.158 毫秒；调用 `prepare_stream()` 后为 38.005 和 76.637 毫秒，这一组包含异步初始化期间的读取和回退到 GDI 的读取。两组都在帧间编码 JPEG，读屏计时不含编码；GDI 组单独记录的编码 P50 和 P95 为 9.414 和 11.232 毫秒。

</details>

## 向外部 Agent 返回截图

宿主支持图片工具结果时，可以在一次对话中复用 `cyberhand mcp --no-cursor`，用法见[把截图送回当前对话](desktop-control.md#把截图送回当前对话)。下表把它与每次新建 `use --once --no-cursor` 进程、再以 Base64 或临时文件返回截图的做法对比。测试使用 `6376eb2` 的 x86-64 基线发布构建、同一桌面任务和空 `PATH`，从发出请求计时到 Python 端读出 64×48 JPEG 的尺寸，共 40 次。表中斜杠前为 P50、后为 P95，单位为毫秒。临时文件一列包含写入和读回。数据不含宿主向模型发送请求的时间。

| 环境 | 常驻 MCP | 单次 Base64 | 单次临时文件 |
| --- | ---: | ---: | ---: |
| Windows 单屏 2560×1600 | 33.32 / 34.96 | 66.76 / 71.40 | 66.84 / 70.86 |
| Debian 13，WSL 2，1600×900 Xvfb 划分双屏 | 0.84 / 0.96 | 3.49 / 4.26 | 3.71 / 4.15 |

**首次建连**　另行测量。在 Windows 上，新复制的程序第一次创建进程耗时 510.03 毫秒，返回第一条协议响应另需 28.95 毫秒，完成初始化、查询工具和显示器再用 0.68 毫秒；同一路径第二次创建进程用时 13.38 毫秒。Linux 上首次的三个阶段分别为 0.38、1.40 和 1.16 毫秒。

**空闲与内存**　采集后保持连接 12 秒，两个平台的进程 CPU 时间增量均低于计时器分辨率；结束时 Windows 的工作集为 12.71 MiB，Linux 的 RSS 为 9.12 MiB。硬件显示与虚拟显示的等待时间差异很大，小块取图的结果不能用来推算整屏帧率。

**复测**　运行 `python -B tests/screenshot_mcp.py target/release/cyberhand --samples 40 --idle 12`，需要 Pillow；Windows 上给程序路径加 `.exe`，并安装 psutil。双屏测量只在没有窗口管理器的独立 1600×900 Xvfb 中追加 `--xvfb`。

## 脚本与长会话

[`ch run`](run.md) 在同一进程中执行多批操作。直接操作只需向会话追加回执。旧版每批都重读模型历史，新版按需读取光标标题所用的首个目标。带有 16,384 条旧记录的会话连续执行 32 批时，新版耗时已接近新建会话。

使用同一台 Ryzen 9 9950X、约 95 GiB 内存的机器，新版为 `d17df39` 的 x86-64 Release 构建。Windows 11 专业版 10.0.26300 使用 Rust 1.100.1 和 clang-cl 23.1.3，主屏 2560×1600，旧版为 `b1c5ba5`。同机 WSL 2 的 Debian 13 使用 Rust 1.99.1 和 Clang 19.1.7，1281×801 Xvfb，旧版为 `49df4ea`。两个基线均已内置解释器。

每次启动独立进程，使用临时配置、空 `PATH` 和 `--no-cursor`。纯计算只编译和运行脚本，其余每批执行一次 `wait 0` 并追加记录。长会话每组预先写入 16,384 条记录，组内沿用同一 UUID。计时包括进程启动、编译脚本、执行和退出。两版交错各测 4 组，每组每项单列首次，再测 30 次，表中分别取各组首次、P50 和 P95 的中位数，单位为毫秒。

| 平台与单次进程的工作量 | 旧版首次 | 旧版 P50 / P95 | 新版首次 | 新版 P50 / P95 |
| --- | ---: | ---: | ---: | ---: |
| Windows，纯计算 | 52.83 | 47.21 / 53.80 | 44.91 | 45.63 / 50.77 |
| Windows，新会话 1 批 | 52.82 | 53.62 / 59.91 | 54.41 | 53.04 / 59.07 |
| Windows，新会话 32 批 | 97.14 | 98.88 / 116.97 | 94.47 | 97.92 / 111.57 |
| Windows，长会话 32 批 | 344.85 | 316.62 / 394.14 | 97.87 | 95.43 / 107.34 |
| Linux，纯计算 | 3.04 | 2.03 / 2.36 | 2.69 | 2.04 / 2.40 |
| Linux，新会话 1 批 | 4.39 | 3.78 / 4.05 | 4.01 | 3.72 / 4.16 |
| Linux，新会话 32 批 | 15.72 | 15.96 / 16.64 | 15.16 | 15.48 / 16.15 |
| Linux，长会话 32 批 | 152.65 | 161.41 / 171.87 | 16.02 | 15.50 / 16.48 |

**首次启动**　各版只复制一次，未清空文件缓存。新复制的程序第一次运行纯计算脚本时，Windows 旧版和新版分别用时 663.02 和 666.93 毫秒，Linux 分别为 2.97 和 2.64 毫秒。Windows 使用 `CREATE_NO_WINDOW`。

**空闲开销**　另起进程续接长会话，确认首批操作落盘后，在第二批等待期间保持停止监听并采样 6 秒。两个平台两版的各组 CPU 时间增量均低于计时器分辨率。观察结束时，Windows 工作集的中位数从 16.31 降至 13.96 MiB，Linux RSS 从 16.32 降至 13.49 MiB。

**Harness 动态工作流**　同一台 Debian 13 虚拟机另用 1600×900 Xvfb，运行 4 轮 [Harness 窗口测试](#harness)。每轮由模拟模型列出 3,640 项，每 8 项有 1 项需要复核，连同列单共发起 4,096 次子代理调用。使用默认的 4 个并发名额，主模型每轮收到一份 122 字节的 `run` 回执。计时从本地 HTTP 对端发出脚本开始，到收到主模型下一次请求为止，含子会话写盘和任务树采样。4 轮耗时为 2.86 至 2.92 秒，中位数 2.87 秒。Harness 进程 CPU 时间的中位数为 1.57 秒，调用前后 RSS 的中位数分别为 134.73 和 146.20 MiB。耗时只反映本地编排和模拟服务的开销，在线模型的延迟和费用取决于每次子代理请求。

## 内置 Agent 的本地开销

用 `python tests/benchmark.py target/release/cyberhand --agent --samples 24 --idle 5` 测量[内置 Agent](agent-and-exec.md#内置-agent) 的本地开销。Windows 路径加 `.exe`，并需要 psutil。测试使用临时配置、空 `PATH` 和本地 HTTP 对端，在可用的桌面上关闭光标，调用 `computer_use` 的 `wait 0`。脚本分别报告从进程启动到首个请求、首次桌面操作，以及之后每次从工具回复到下一次请求的 P50 和 P95；最后暂缓返回 `handoff`，观察停止监听期间的 CPU 时间和驻留内存。结果不含在线模型推理的耗时。

下表使用 `10c5ac3` 的 x86-64 发布构建。启动和首次操作各计时一次，后续往返采样 24 次，单位为毫秒。驻留内存取 5 秒等待结束时的进程工作集；等待期间，两个环境的进程 CPU 时间增量均低于计时器分辨率。

| 环境 | 启动至首个请求 | 首次桌面操作 | 连续往返 P50 / P95 | 驻留内存 |
| --- | ---: | ---: | ---: | ---: |
| Windows，交互式桌面 | 51.085 | 7.366 | 2.034 / 6.681 | 14.46 MiB |
| Linux，1280×800 Xvfb | 3.019 | 1.955 | 0.704 / 0.744 | 10.38 MiB |

测试覆盖整个工具往返，包括本地 HTTP、会话记录和停止监听，不能据此推算单次原生输入的耗时。

## Wayland 直接控制

用 `tests/wayland.py` 在 Core i7-14650HX、Arch Linux 和 Sway 1.12 的无头输出上测试 x86-64 Release 构建。分辨率为 1280×800，缩放为 1，使用 Pixman 和 GTK 4.24.2，关闭 Xwayland，只复制一个 CLI 并清空 `PATH`。每个动作先计时一次，再采样 50 次，单位为毫秒。`--once` 每次启动新进程，系统文件缓存已预热；长连接复用同一个 `use connect` 进程，首条命令不计服务启动时间。

| 动作 | 单次进程首次 | 单次进程 P50 / P95 | 长连接首次 | 长连接 P50 / P95 |
| --- | ---: | ---: | ---: | ---: |
| 枚举显示器 | 1.520 | 1.432 / 1.617 | 1.574 | 0.065 / 0.322 |
| 移动一个像素 | 18.961 | 19.143 / 19.885 | 17.680 | 17.782 / 18.443 |
| 整屏 JPEG，含 Base64 返回 | 6.474 | 16.025 / 16.655 | 4.968 | 16.031 / 16.189 |

测试座席没有物理设备，每次移入首个虚拟指针时，都要留出时间让应用绑定设备。在已连接虚拟指针的 Sway 会话中另测 50 次，移动的单次进程 P50 和 P95 为 1.858 和 1.958 毫秒，长连接为 0.290 和 0.355 毫秒。两组均不含桌面门户授权。

表中 50 次长连接截图消耗服务进程 CPU 时间 200 毫秒，结束时 RSS 为 8.30 MiB，峰值为 12.52 MiB。保持连接和断开连接后各空闲 5 秒，进程 CPU 时间增量均低于计时器分辨率。这些资源数据不含命令行客户端、合成器和测试窗口。

测试的前置条件见[屏幕批注与 Wayland](#屏幕批注与-wayland)，日常使用见[在 Wayland 上使用](install.md#在-wayland-上使用)。

## X11 输入

### 文本与滚轮

在独立的 1600×900 Xvfb 中，用同一个 Tk 文本框比较三个版本的 Release CLI：A 为 `8fb8a65`，B 为 `afd2fcf`，C 为 `6c65d0d`。测试进程和服务限定在逻辑处理器 0、2、4、6，按 ABC、CBA、CAB、BAC 的顺序交错运行，每版 4 组。每次都复用长连接和同一任务，并关闭光标；每个场景先执行一次，再采样 24 次。下表比较 A 和 C，分别取各组 P50、P95 和服务 CPU 时间的中位数。

计时从发出命令开始，到收到回复为止，期间窗口同时处理事件。每次回复后，测试读取实际文本，或核对滚轮事件的位置、数量和可见区域的变化，并检查按键、鼠标按钮和键盘映射是否恢复。

| 操作 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU ms，24 次合计，旧 → 新 |
| --- | ---: | ---: | ---: |
| 12 字符 | 6.160 / 6.983 | 2.040 / 2.677 | 50 → 20 |
| 512 字符，无 Shift | 155.460 / 196.735 | 57.236 / 63.373 | 1455 → 580 |
| 512 字符，含 Shift | 222.266 / 267.607 | 81.625 / 102.691 | 2120 → 815 |
| 128 个重复汉字 | 99.991 / 108.796 | 42.826 / 46.795 | 420 → 165 |
| 80 个不同汉字 | 360.071 / 376.146 | 153.648 / 156.466 | 680 → 185 |
| 88 字符中文句子 | 371.724 / 388.630 | 182.949 / 186.093 | 600 → 210 |
| 232 字符，中英文混排 | 413.885 / 453.887 | 57.075 / 61.796 | 785 → 295 |
| 滚动 10 格 | 2.355 / 3.696 | 1.923 / 2.703 | 25 → 20 |
| 滚动 100 格 | 17.540 / 21.220 | 11.303 / 13.287 | 145 → 100 |

测完所有场景后，服务工作集峰值的中位数从 8.62 MiB 增至 8.72 MiB。混排样本重复输入相同的中英文和数字。遇到大量不同的字符时，键盘映射仍需分批替换，耗时取决于文本和系统键盘布局。

混排的组间波动较大：B 和 C 的 4 组 P50 分别在 55.041 至 86.766 毫秒和 55.754 至 84.285 毫秒之间。另一次未限定处理器的 A、B 对照中，混排 P50 从 414.128 降至 57.712 毫秒，滚动 100 格从 18.328 降至 11.995 毫秒。

**焦点保护的代价**　逐字保护焦点会延迟其他 X11 客户端的请求。用 `8fb8a65` 和 `04e07ab` 在同一个 Xvfb 中每组连续输入 12 次 1,120 字符的混合文本，另一进程每次查询焦点后等待 350 微秒。取 4 组查询 P95 的中位数，旧版为 173 微秒，新版为 474 微秒。此项测量使用本地连接。

### 连续绘画

在独立的 1600×900 Xvfb 上，用 `7d3c175` 的测试脚本比较 `0f96d99` 和 `0abe719` 的 CLI。测试通过长连接在 Tk 画布上绘制 60 段折线，等待回复时保持 Tk 事件循环运行。每段设定 8 毫秒，每笔核对按下、60 次移动、松开及所有拐点的顺序。测试使用默认光标，测试进程和服务限定在逻辑处理器 0、2、4、6。两版都保留每个采样点的屏幕和按键检查；新版把这些查询与需要的起始窗口检查一并发送，全部通过后才移动，等待用户松键后还会重新检查起始窗口。

两版按旧、新、新、旧和新、旧、旧、新交错运行，每版 4 组，每组 16 笔。笔画时长用画布收到的按下和松开时间戳计算，CPU 时间按整组增量折算，包含首次显示光标的开销，均取各组中位数。Xvfb 同时承担画布的绘制工作。

| 版本 | 笔画 P50 / P95 ms | 服务 CPU ms/笔 | Xvfb CPU ms/笔 | 服务峰值 MiB |
| --- | ---: | ---: | ---: | ---: |
| `0f96d99` | 481.5 / 482 | 14.06 | 17.50 | 9.14 |
| `0abe719` | 481 / 482 | 12.81 | 17.50 | 9.22 |

**干扰下的顺序**　另在第 8 次移动后让 X 服务器暂停 72 毫秒，或让另一个客户端按住 F12 约 72 毫秒。每个版本在每个场景下各画 20 笔，都按顺序收到了全部拐点，P95 为 482 毫秒。X11 在确认一次移动后至少等 2 毫秒再发送下一次，以减少延迟后集中发送造成的事件合并。

**更短的分段**　把每段缩短到 4 毫秒并关闭光标，同时用 XInput 2.1 记录原始移动。保持 Tk 事件循环运行时，两版各画 48 笔，系统和画布每笔都收到了 60 次移动。

**应用跟不上时**　绘图应用来不及处理事件时，轨迹可能丢失拐点。此前让 Tk 在处理事件后休眠 1 毫秒，旧版 120 笔中未观察到漏点，新版有 2 笔共漏 3 个点。把休眠延长到 3.5 毫秒后，系统每笔仍收到 60 次移动，Tk 则在旧版 20 笔中的 11 笔、新版 20 笔中的 10 笔合并了移动。

## JPEG 编码

### 分段编码

运行 `1e8240f` 的 `measure_jpeg_bands`，在同一个 Release 测试程序中交错测量单线程的整图编码和截图所用的分段编码。两条路径都复用编码器并返回独立的 JPEG，质量 85，色度采样 4:2:0。每个场景预热 4 帧后采样 40 帧，P50 和 P95 分别取从快到慢的第 20、38 个样本；表中为两轮的中位数，单位为毫秒。Windows 将测试进程限制在逻辑处理器 0、2、4、6、8、10，Linux 不绑定处理器。计时只含合成 BGRA 图的编码，不含生成画面、读屏、IPC 和写盘。

| 图像和变化 | Windows 单线程 | Windows 分段 | Linux 单线程 | Linux 分段 | 参考数据 MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1280×800 混合图，整帧变化 | 2.478 / 2.872 | 1.121 / 1.525 | 2.565 / 2.992 | 1.261 / 1.753 | 0.00 |
| 1280×800 混合图，静止 | 2.284 / 2.808 | 0.284 / 0.540 | 2.378 / 2.652 | 0.289 / 0.398 | 1.26 |
| 2560×1600 混合图，整帧变化 | 11.305 / 12.911 | 3.926 / 5.654 | 10.202 / 11.657 | 3.603 / 4.422 | 0.00 |
| 2560×1600 混合图，静止 | 9.583 / 10.899 | 1.649 / 2.049 | 9.714 / 11.819 | 1.411 / 1.792 | 4.87 |
| 3840×2160 混合图，整帧变化 | 20.022 / 22.238 | 6.701 / 8.507 | 21.946 / 25.267 | 7.730 / 9.856 | 0.00 |
| 3840×2160 混合图，静止 | 19.403 / 21.934 | 3.609 / 4.470 | 20.353 / 24.217 | 3.244 / 4.400 | 9.67 |
| 3840×2160 文档，静止 | 16.369 / 17.791 | 2.894 / 3.780 | 16.832 / 18.331 | 2.658 / 3.457 | 3.44 |
| 3840×2160 文档，32 行变化 | 16.530 / 19.473 | 3.463 / 4.443 | 16.724 / 18.055 | 3.054 / 3.836 | 3.02 |
| 3840×2160 渐变侧栏，静止 | 16.617 / 17.720 | 3.468 / 4.134 | 17.478 / 19.489 | 3.168 / 4.423 | 9.53 |

末列是最后一帧之后保留的参考像素和索引，不含原始画面、编码器和输出。连续三次编码长度相同时，才尝试保存该段的参考数据，第三帧可能因此变慢。下一帧仍要重新读屏并逐字节核对，只有完全相同的分段才能复用。每个采集器最多保留 16 MiB 参考数据，采集线程空闲 500 毫秒后释放。两种编码的 JPEG 字节可能不同；单元测试对照解码后的像素，覆盖尺寸不是 16 的倍数和重启标记回绕的情况。参考数据的 AVX2 校验另见[截图 JPEG 缓存校验的 AVX2 实测](jpeg-avx2.md)。

### SIMD 与编译器

另用 1280×800 混合图单测 JPEG 编码，每组 40 帧，每种配置交错运行 4 组，取各组 P50 的中位数。用同一可执行文件设置 `JSIMD_FORCENONE=1`，关闭 libjpeg-turbo 内置的 SIMD 后，Windows 和 Linux 分别为 9.645 和 13.630 毫秒；启用内置 SIMD 后分别为 2.824 和 3.148 毫秒。三个尺寸、两种图案的 JPEG 逐字节一致。编码、采集和进程内截图的独立测试命令见[核心库文档](../crates/computer-use/README.md)。

在 Windows x64 的 Core i7-13650HX 上，用 Rust 1.100.0 的发布配置交错测试原生 JPEG 编译器。下表取 `compare_jpeg_codecs` 中 1280×800 混合图每组 40 帧的 P50 和 P95，再分别取各组的中位数。各配置均开启 SIMD，质量 85，色度采样 4:2:0，输出均为 453175 字节，RGB 平均绝对误差均为 6.6186。

| 原生编译器 | 组数 | P50（毫秒） | P95（毫秒） |
| --- | ---: | ---: | ---: |
| clang-cl 18.1.8（`/O2`） | 4 | 2.930 | 3.2635 |
| MSVC 19.51.36248.0（`/O2`） | 4 | 2.968 | 3.2665 |
| MinGW-w64 GCC 14.1.0（`-O3`） | 5 | 3.528 | 3.9790 |

这组测试里 Clang 的 P50 最低，比 MSVC 低约 1.3%，两者 P95 接近。GCC 组同时换用了 Windows GNU 目标。Clang 组为避开旧的 CMake 缓存，将 `turbojpeg-sys` 的 Cargo 优化级别单独设为 2，原生 C 代码使用表中的 `/O2`。

**全新构建复测**　用全新目录和仓库默认的发布配置重新构建 Clang 版本，固定到同一个逻辑处理器，与 MSVC 交错复测各 6 组，混合图 P50 分别为 3.0985 和 3.119 毫秒。不同画面的排序会变：色块图的 P50 分别为 1.500 和 1.4985 毫秒。

**优化级别**　单独比较 Windows 上的 Clang 优化级别时，保持相同的 Rust 发布配置和 NASM 2.16.03，固定到同一逻辑处理器，交错运行各 8 组。混合图使用 `/O2` 时 P50 和 P95 为 2.9405 和 3.320 毫秒，追加 `/clang:-O3` 后为 2.985 和 3.338 毫秒。Windows 发布构建使用 `/O2`。

**Linux**　在同机 WSL 2 的 Debian 12 中，使用 Rust 1.98.1 和相同的 Linux GNU 目标，Clang 14.0.6 和 GCC 12.2.0 均使用 `-O3` 和 SIMD。混合图交错运行各 6 组，不绑定处理器：Clang 的 P50 和 P95 为 2.666 和 3.0095 毫秒，GCC 为 2.7525 和 3.0675 毫秒，两者的输出大小和 RGB 误差与上表一致。以上比较只计 JPEG 编码，不能据此推算整次截图或其他机器的加速幅度。

**程序体积**　在上述环境中用 Clang 编译原生代码，Windows（`931cfd6`）和 Linux（`6c65d0d`）的单文件 CLI 分别为 19.14 和 16.63 MiB，包含桌面核心、模型传输、TLS、WebRTC、视频编解码和 SQLite。使用宿主默认发布配置编译的独立截图示例分别为 2.85 和 4.60 MiB；示例只链接所用功能，其他宿主的开销取决于调用范围。

## 专项对照

下面两组对照分别考察重复显示动作摘要和在同一目录中恢复任务，都在同一环境中交错比较新旧版本。

### 重复显示动作摘要

长连接在动作与等待提示之间反复切换。使用 `--cursor-detail summary wait 0` 比较 `1e8240f` 和 `04e07ab`：两个版本都缓存渲染结果，后者还复用原生位图。每版交错测 4 组，取各组 P50 和 P95 的中位数，CPU 时间按每次操作折算。

| 平台 | 每组次数 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU µs，旧 → 新 |
| --- | ---: | ---: | ---: | ---: |
| Windows | 200 | 1.921 / 2.919 | 1.435 / 2.421 | 1563 → 1445 |
| Linux | 504 | 0.791 / 1.080 | 0.668 / 0.955 | 401 → 304 |

Windows 使用摘要时，服务的 GDI 对象从 7 个增至 11 个，切回名称后恢复为 7 个。X11 服务器额外保留最多两张位图，切出摘要后释放。同组 Xvfb 的 CPU 时间从每次 291 微秒降至 244 微秒。

### 在同一目录中恢复不同任务

在 `use connect` 中发送 `--continue --no-cursor wait 0`，核对每次返回的任务 ID。匹配位置按文件修改时间从新到旧计数，第 32 位需要先跳过 31 份其他调用方的日志。Windows 比较 `04e07ab` 与 `931cfd6`，Linux 比较 `afd2fcf` 与 `6c65d0d`；Linux 的测试进程和服务限定在逻辑处理器 0、2、4、6。两轮分别按旧、新、新、旧和新、旧、旧、新交错运行，每版共 4 组，每组单独记录首次请求，再采样 64 次。下表取各组 P50、P95 和服务 CPU 时间的中位数。

| 平台 | 任务数 | 匹配位置 | 旧版 P50 / P95 ms | 新版 P50 / P95 ms | 服务 CPU ms，64 次合计，旧 → 新 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Windows | 1 | 1 | 1.476 / 3.201 | 1.514 / 3.083 | 78.1 → 93.8 |
| Windows | 1000 | 1 | 4.549 / 6.391 | 2.988 / 4.522 | 281.3 → 164.1 |
| Windows | 1000 | 32 | 5.918 / 7.206 | 4.606 / 6.555 | 359.4 → 312.5 |
| Windows | 1000 | 240 | 15.269 / 16.653 | 14.290 / 16.456 | 953.1 → 882.8 |
| Linux | 1 | 1 | 0.386 / 0.620 | 0.362 / 0.542 | 10 → 5 |
| Linux | 1000 | 1 | 2.196 / 3.047 | 1.501 / 1.954 | 120 → 80 |
| Linux | 1000 | 32 | 2.172 / 2.538 | 1.544 / 1.937 | 125 → 85 |
| Linux | 1000 | 240 | 2.611 / 3.181 | 2.026 / 2.490 | 145 → 110 |

在 1,000 个任务中命中最新一项时，Windows 和 Linux 的 P50 分别降低 34% 和 32%。单任务时差异在 0.04 毫秒以内，Windows 的 P50 略有上升。这台 Linux 主机以 10 毫秒为单位采样 CPU 时间，单任务组的差异小于一个计时单位。

**分页枚举**　为单独测量分页枚举的影响，另用 `0abe719` 作基准，该版本已省去为无关文件拼接完整路径的开销。1,000 个任务中命中最新一项时，Windows 的 P50 和 P95 从 3.864 和 5.757 毫秒变为 3.129 和 6.419 毫秒，Linux 从 3.765 和 4.419 毫秒变为 3.231 和 3.993 毫秒。两轮测试的系统负载不同；Windows 这轮的 P95 有所上升，第一组结束后为避开桌面输入暂停过一次。

**内存**　完成第 240 位查找后，Windows 服务工作集峰值的中位数从 13.10 MiB 降至 12.89 MiB，Linux 从 8.60 MiB 增至 9.12 MiB。另在 Linux 上按相同顺序每组测 12 次，读取 `/proc/<pid>/smaps`：第 240 位查找结束后，堆驻留量的中位数从 348 KiB 降至 282 KiB，可执行文件映射的驻留量从 6,122 KiB 增至 6,888 KiB。

每次查找仍会枚举目录，并检查日志当前的修改时间，其他进程追加的任务可以立即参与匹配。已知任务 ID 时，可用 `--session` 跳过目录查找。

## 复测命令

测量单次进程之前，先检查测试环境是否继承了构建工具的动态库搜索路径。一次 WSL 2 复测中，`LD_LIBRARY_PATH` 包含 Windows 挂载盘上的目录，连 `/usr/bin/true` 的启动中位数都达到 181.7 毫秒；只保留 Linux 本地目录时为 1.0 毫秒。两组交错测量各 6 次。可以在测试命令前加 `env -u LD_LIBRARY_PATH` 做对照，它只对该进程及其子进程生效。

用以下命令在自己的机器上复测。按[从源码构建](install.md#从源码构建)选择编译器，命令中的路径应与实际构建目录一致。Windows 可执行文件名加 `.exe`，资源采样需要 Python 的 `psutil`。**`--move` 会实际移动指针，只能在隔离桌面上添加。**

```sh
cargo build --release --locked
python tests/benchmark.py target/release/cyberhand --samples 24 --stress 500 --idle 10
python tests/benchmark.py target/release/cyberhand --run --samples 30 --idle 6
python tests/benchmark.py target/release/cyberhand --resume --samples 24
python tests/benchmark.py target/release/cyberhand --lookup --samples 64
python tests/benchmark.py target/release/cyberhand --annotations --samples 16 --idle 4
```

第一条 [`tests/benchmark.py`](../tests/benchmark.py) 命令对应[直接控制与常驻服务](#直接控制与常驻服务)中的测量。其余选项各测一项。

- **`--run`**　测量[脚本与长会话](#脚本与长会话)。对照不同构建时，用同一份测试脚本分别指定两个程序的路径。该项需要桌面，不移动指针或发送按键。
- **`--resume`**　单独测量会话恢复。测试生成两份已压缩的临时日志，分别包含 100 和 100,000 条旧操作。每次新建 `exec` 进程，计时到本机回环端收到首个请求，并采样进程截至此时的峰值工作集。回环端核对初始目标、最新摘要和保留事件各出现一次，随后直接交接。此测试不调用在线模型，不截图，也不发送桌面输入。
- **`--lookup`**　单独测量 `use --continue --no-cursor wait 0` 的长连接往返，结果见[在同一目录中恢复不同任务](#在同一目录中恢复不同任务)。脚本在临时目录里建立真实任务，再从这份日志生成同目录下其他调用方的任务，不开启模型连接。每次计时前恢复目标文件的修改时间，避免一次追加让后续匹配都变成最新任务。
- **`--annotations`**　在临时配置下显示小箭头，分别统计单次绘制（含 8 毫秒展示）、冷启动服务并绘制、长连接移动和静置时的资源占用。全程不发送键鼠输入。

以下两条 X11 测试命令需要 Tk、Pillow 和 `libXtst`。**测试会移动指针、临时修改键盘映射，并向控件发送按键、滚轮或绘画事件，只能在独立的 Xvfb 中运行**。比较两个版本时，用同一个脚本依次指定各自的 Release 可执行文件。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" taskset -c 0,2,4,6 python3 tests/benchmark.py target/release/cyberhand --xvfb-input --samples 24
xvfb-run -a -s "-noreset -screen 0 1600x900x24" taskset -c 0,2,4,6 python3 tests/gestures.py target/release/cyberhand --xvfb --stroke-samples 16
```

`--stroke-samples` 单独测量带光标的 60 段折线，检查画布实际收到的每个顶点和最终按键状态。`taskset` 约束测试进程和服务；请按本机可用的逻辑处理器调整编号，或删去 `taskset -c 0,2,4,6`。

向外部 Agent 返回截图、内置 Agent 和 Wayland 的测量命令，分别见[向外部 Agent 返回截图](#向外部-agent-返回截图)、[内置 Agent 的本地开销](#内置-agent-的本地开销)和[屏幕批注与 Wayland](#屏幕批注与-wayland)。

## 自动化与实机测试

下列测试覆盖核心库、CLI、Harness 和真实模型。Windows 路径加 `.exe`。**不少桌面测试会移动鼠标、发送按键或切换焦点，运行前请对照下表选择环境；真实模型测试会产生 API 费用。**

| 测试 | 对桌面的影响 | 运行位置 |
| --- | --- | --- |
| `tests/desktop.py` | 移动鼠标、发送按键，并在画布上画一笔 | 空闲的交互式桌面 |
| `tests/windows_pointer.py` | 绘制闭合笔画、拖动和点击，并在按住鼠标时关闭起始窗口 | 空闲的 Windows 桌面 |
| `tests/workflow.py` | 混用控件操作、局部截图和物理键鼠 | Windows 的空闲桌面，或 Linux 的隔离 Xvfb |
| `tests/displays.py` | 短暂显示色块并移动指针 | Windows 的空闲双屏桌面；Linux 只在专用 Xvfb |
| `tests/windows_capture.py` | 短暂显示黑白色块，不发送输入 | 空闲的 Windows 桌面 |
| `tests/harness.py` | 切换焦点、发送按键 | Windows 上没有其他 Harness 实例的空闲测试桌面；Linux 用独立 Xvfb |
| `tests/harness_commands.py` | 只向测试窗口投递按键消息 | 脚本创建的私有 Windows 桌面，不切换交互桌面 |
| `tests/harness_wayland.py` | 发送按键并截取菜单图像 | 脚本创建的无头 Sway 桌面，禁用 Xwayland |
| `tests/gestures.py`、`tests/benchmark.py --xvfb-input` | 移动指针、临时修改键盘映射，发送按键、滚轮或绘画事件 | 只在独立 Xvfb |
| `tests/benchmark.py --move` | 实际移动指针 | 只在隔离桌面 |
| 停止快捷键测试（`--test transport`） | 发送测试按键；会检查 Xvfb 进程，拒绝在普通桌面发送 | 独立的 Linux 虚拟桌面 |

`tests/exec_live.py`、`tests/agent_live.py`、`tests/harness_live.py` 和 `tests/agent_speech.py` 调用真实模型，会产生 API 费用，见[真实模型](#真实模型)和[语音](#语音)。

### 基础检查

以下命令依次运行工作区测试、Clippy 和构建，再用调试版 CLI 运行常驻服务、桌面和无障碍测试，最后两条运行默认忽略的 Rust 测试。其中 `tests/desktop.py` 会移动鼠标并发送按键，请在空闲的交互式桌面上运行。

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --locked
python tests/resident.py target/debug/cyberhand
python tests/desktop.py target/debug/cyberhand
python tests/desktop.py target/debug/cyberhand --daemon
python tests/accessibility.py target/debug/cyberhand
python tests/accessibility.py target/debug/cyberhand --daemon
cargo test --locked -p cyberhand-computer-use disconnect_cancels -- --ignored
cargo test --locked --test transport -- --ignored --nocapture loopback
```

`tests/desktop.py` 与 `tests/accessibility.py` 的说明见[桌面输入与无障碍](#桌面输入与无障碍)。传输测试使用内置编码器和本地回环对端，无需在线模型或 API 密钥。连续启动多个 CLI 进程时，建议给 Xvfb 传入 `-noreset`，避免最后一个客户端断开时重置显示服务。

### 停止快捷键

停止快捷键的自动化测试使用 Rust 核心库和实际 CLI。下列命令在独立的 Linux 虚拟桌面中运行，覆盖并发任务的按键来源、慢按和双击、键位重映射、按键释放、丢弃预读命令和模型收尾；委托路径还会验证宿主收到了停止信息，而执行模型没有收到额外请求。测试会检查 Xvfb 进程，拒绝在普通桌面发送测试按键。

```sh
cargo build --release --locked --bin cyberhand
CYBERHAND_TEST_BINARY="$PWD/target/release/cyberhand" \
  xvfb-run -a -s "-noreset -screen 0 1280x800x24" \
  cargo test --locked --test transport -- --ignored --test-threads=1
```

**手动核对**　在 Windows 或 X11 上用实体键盘核对默认快捷键时，先选一个可以安全接收 Esc 的前台应用，再运行 `cyberhand use --once wait 8000`。先间隔约一秒按两次 Esc，等待应正常结束并返回 `ok`。重新运行同一命令，在 400 毫秒内按下、松开并再次按下 Esc，应立即返回 `handoff` 和 `user_stop`。停止机制见[安全停止与人工接管](desktop-control.md#安全停止与人工接管)。

### 桌面输入与无障碍

请在空闲的交互式桌面上运行桌面测试。`tests/desktop.py` 使用 Tk 和 Pillow，会移动鼠标、发送按键并在画布上画一笔。加 `--output pad.png` 可以只保存画布区域，目标文件须尚不存在。Windows 上可加 `--secondary`，在副屏测试全桌面输入、局部截图和模型坐标。

在空闲的 Windows 桌面运行 `python tests/windows_pointer.py target/release/cyberhand.exe --interactive`，可加 `--secondary` 在副屏运行。测试窗口通过 `WM_POINTER` 消息核对闭合笔画的每个拐点、拖动和点击，覆盖单次调用、后台服务和长连接三种方式，每种方式都分别开启和关闭 Agent 光标。测试还会在按住鼠标时关闭起始窗口，检查指针是否停止移动并释放按键。

无障碍测试比较勾选前后的控件像素和光标位置。默认还会用 [`ch run`](run.md) 在测试窗口中查找、填写和读回文本框，再由独立的 `ch use` 进程沿用原会话和控件引用还原文字，核对焦点和指针位置。Windows 使用原生控件，可加 `--cover` 验证窗口被遮挡时的位置。Linux 需要 GTK 3 和 AT-SPI 会话。在 Xvfb 中运行时，先启动 IceWM 等窗口管理器，供 `list-windows` 枚举测试窗口。

`tests/workflow.py` 在同一张原生表单上混用控件操作、局部截图和物理键鼠，停止临时服务后再用 `--continue` 读回并修改原字段。Windows 在空闲桌面运行 `python tests/workflow.py target/debug/cyberhand.exe --interactive`。Linux 在上文 GTK 无障碍测试所用的隔离 Xvfb 会话中运行 `python3 tests/workflow.py target/debug/cyberhand --xvfb`，还会用脚本根据控件边界点击并输入文字，对照局部截图像素检查批注的显示和退出后的清理。

### 多显示器、采集与手势

双屏测试需要 Python 的 Pillow 解码 JPEG。Windows 在空闲的双屏桌面执行 `python tests/displays.py target/release/cyberhand.exe`，测试会短暂显示色块并移动指针；用 `tests/accessibility.py` 的 `--secondary` 或 `--span` 可以检查副屏或跨屏窗口中的勾选框与光标。Linux 的双屏测试用 Tk 把色块从副屏拖到主屏，依据按下、移动和释放事件以及两屏的前后截图确认落点，只在专用的 Xvfb 中执行。

在空闲的 Windows 桌面运行 `python tests/windows_capture.py target/release/cyberhand.exe --interactive`，需要 Pillow 和 psutil。测试会在屏幕上短暂显示黑白色块，不发送输入：它先用系统读点确认颜色已经变化，再逐张核验 JPEG，并检查采集进程的复用、断开和退出后的内存。主屏至少需要 1024×640。连接了其他屏幕时，还会检查切屏后的截图尺寸、原点和子进程复用，并在至少 256×256 的副屏上核验同尺寸跨屏裁剪和整屏截图的像素。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 tests/displays.py target/release/cyberhand --xvfb
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 tests/gestures.py target/release/cyberhand --xvfb
CYBERHAND_TEST_XVFB=1 xvfb-run -a -s "-noreset -screen 0 1600x900x24" \
  cargo test --locked -p cyberhand-computer-use --lib reject_moved_or_replaced_monitor_without_resize -- --ignored
```

`tests/gestures.py` 在 Tk 画布中绘制三条轨迹，依据控件收到的事件和截图像素检查路径，并验证接管、取消、关闭目标和切换显示器时都能释放输入。它还会在专用 Xvfb 上测试长文本、美式与德式键盘布局的切换，以及临时键码的恢复。测试环境需要 `libXtst` 和 `setxkbmap`。可加 `--output drawing.jpg` 保存画布截图，目标文件须尚不存在。

脚本中断测试在按住 Ctrl、Shift 和鼠标键绘画时，分别用双击 Esc 和 `SIGINT` 停止 `ch run`。测试核对按键已释放、回执保留已完成的动作数并标记 `partial`，同一批和下一批里排在绘画之后的点击都没有送达。

### 屏幕批注与 Wayland

在 Linux 的独立 Xvfb 中验证[屏幕批注](desktop-control.md#屏幕批注)需要 Pillow。下例按像素检查帆船画面和贴图，随后验证 Harness 的流光开关、双会话暂存和键盘恢复；只测 CLI 时，可以省略 `--harness` 及其路径。

```sh
dbus-run-session -- xvfb-run -a -s "-noreset -screen 0 1280x800x24" \
  python3 -B tests/annotations.py target/release/cyberhand --xvfb --harness target/release/cyberhand-harness
```

在 Linux 上用 `python3 -B tests/wayland.py target/release/cyberhand --samples 50 --idle 5` 验证原生 Wayland。测试主机需要 Sway、GTK 4、PyGObject、Pycairo 和 Pillow。脚本在独立的无头 Sway 会话中禁用 Xwayland，复制单个 CLI 并清空其 `PATH`，核对整屏和局部像素、批注穿透、输入事件、跨窗口焦点变化、常驻服务延迟和空闲开销。它还会在鼠标按住时用 `SIGINT` 中断 `ch run`，从 GTK 收到的事件核实按钮已松开、后续点击已丢弃，原会话仍可继续。独立的 `pointer` 查询需要合成器支持光标位置元数据。测量结果见[Wayland 直接控制](#wayland-直接控制)。

### 真实模型

**真实模型测试会产生 API 费用**。把 `CYBERHAND_TEST_URL` 设为兼容 DeepSeek V4.1 Flash 的服务地址，按[接口协议](configuration.md#接口协议)中的 `base_url` 规则填写；用 `CYBERHAND_TEST_KEY` 提供测试密钥，然后运行 `python tests/exec_live.py target/release/cyberhand --live`。脚本默认依次测试三种协议，也可以加 `--api openai-completions`、`--api openai-responses` 或 `--api anthropic-messages` 单独验证。Linux 通过 `xvfb-run` 创建独立桌面，用 Tk 按钮回调核对点击次数，并测试恢复会话；Windows 只发送指定测试窗口的控件树，核对复选框和文本框的最终值。

在上述命令后加 `--compact` 可以验证长任务恢复：每种协议先在临时配置中通过 `use connect` 执行 420 次 `wait 0`，再让 `exec --session` 以 8,192 token 的本地窗口预算继续任务。测试同时核对实际控件状态、摘要记录、压缩次数及原始操作记录。

`cargo test --locked --test agent` 使用本地协议对端，检查附件编码、语音指令的作用范围、模态拒绝、搜索与抓取、工具权限、子代理和压缩恢复。真实模型联调使用 `python tests/agent_live.py target/release/cyberhand --live --api openai-completions`，环境变量与 `exec_live.py` 相同，也可换用 `openai-responses` 或 `anthropic-messages`。测试要求主模型先委托执行，再亲自核对独立测试窗口的状态：Windows 使用无障碍控件，Linux 在隔离桌面中检查点击次数和截图中的随机回执。

[`tests/harness_live.py`](../tests/harness_live.py) 使用相同的模型环境变量，同样会产生 API 费用。它在独立桌面运行 Harness，把合成图片、表格和窗口交给实际模型，要求两个子代理核对库存和 IANA 的公开网页。测试通过 IPC 回答问题，核对两个应用的实际状态、交付文件和网页来源。运行需要 GTK、AT-SPI、Tk、Pillow、DejaVu 字体、IceWM 和可用的图形驱动。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- sh -ec '
  export NO_AT_BRIDGE=0 GTK_MODULES=gail:atk-bridge
  icewm >/dev/null 2>&1 &
  sleep 1
  python3 -B tests/harness_live.py target/release/cyberhand-harness --live --api openai-completions
'
```

### Harness

用 `cargo test --locked -p cyberhand-harness --lib` 验证编辑、会话与协议。在有图形设备的环境中，可用 `cargo test --locked -p cyberhand-harness --lib -- --include-ignored render::` 单独对照离屏渲染结果，无需发送模型请求。

**设备测试会访问真实桌面。** 去掉 `render::` 而保留 `--include-ignored` 会同时运行设备和通话测试，其中回环测试会采集主屏画面，Windows 音频测试还会打开默认麦克风和播放设备。请在允许采集的隔离测试环境中运行这些测试。

用 [`tests/harness.py`](../tests/harness.py) 验证实际窗口，先分别构建发布版 CLI 和 Harness。脚本使用临时配置，由本地 HTTP 服务模拟模型回复，无需密钥。它通过 CLI 输入草稿、收起再唤回，连续回答一道选择题和一道自由输入题，随后重启并检查固定会话、`/new`、`/resume` 和 `/pin`。Windows 需要 Python 的 `psutil`，请在没有其他 Harness 实例的空闲测试桌面上运行，期间会切换焦点和发送按键。Linux 使用独立 Xvfb，在输入框下方放置另一个窗口，检查透明区的点击穿透、附件的移除和撤销，以及拖出发送键再松开时的行为。

Linux 的[动态工作流](run.md#动态工作流)测试让一组等待用户回答，另一组根据子代理的报告决定是否更换问题。它核对任务树、旧问题的失效和新答案的送达，再按任务 ID 单独停止 `run`，确认问题卡片已撤销，主模型可以继续处理请求。批量测试会先占满 4 个名额，逆序回复首批请求，再按需分派复核，检查结果顺序、总数和主模型收到的内容。测量口径见[脚本与长会话](#脚本与长会话)。

```powershell
python -B tests/harness.py target/release/cyberhand.exe target/release/cyberhand-harness.exe --interactive
```

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 -B tests/harness.py target/release/cyberhand target/release/cyberhand-harness --xvfb
xvfb-run -a -s "-noreset -screen 0 1600x900x24" \
  cargo test --locked -p cyberhand-harness --test tray -- --ignored
```

**唤回计时**　`--samples` 控制重复唤回的次数，`--idle` 设置两段空闲观察的秒数。首次启动在 Windows 上计时到窗口可见，在 Xvfb 中计时到窗口获得焦点。快捷键唤回从长连接发起输入前的检查开始计时，到确认焦点为止，分别记录后台首次唤回、连续唤回和空闲后唤回；这些时间不包括显示器实际完成刷新的等待。Xvfb 的窗口测试需要 Pillow 生成大图、核对唤回后的缩略图像素，还需要 `setxkbmap` 在独立显示服务上切换美式、德式和俄式布局，并核对快捷键的恢复。

**内存变化**　在 Windows 上可加 `--samples 100` 检查重复唤回时的内存变化。每次唤回后，脚本查询系统判定的点击目标，核对玻璃中心和透明留白，再让浮窗停留 125 毫秒，供实时背景刷新；这两步都在计时结束后执行。对比第 5 次和最后一次收起时的私有提交量与工作集，可以区分持续增长和首次使用图形设备的开销。

**指令响应**　先用 `cargo build --locked --release -p cyberhand-cli -p cyberhand-harness --bins` 构建。分别计时进程启动、首次打开 `/`、重复打开和逐键筛选。一个筛选周期依次输入 `n`、`e`、`w`、退格和 `w`，每步检查候选窗口的身份和高度。延迟从发送前的目标检查算起，到系统报告可见窗口达到预期尺寸为止，不含显示器实际扫描输出的时间。对照旧版时去掉 `--expect-reuse`。

Windows 使用 [私有桌面测试](../tests/harness_commands.py)，需要 Python、psutil 和能用 `VK_OEM_2` 输入 `/` 的键盘布局。脚本启动独立进程并清空其 `PATH`。最后一次启动还会在不等待中间画面的情况下快速键入 `/new`，检查错拼时按 Enter 不切换会话、退格改正后再确认会新建会话，并检查短时复用的隐藏窗口按时释放。

```powershell
python -B tests/harness_commands.py target/release/cyberhand-harness.exe --cold 20 --samples 40 --idle 5 --expect-reuse
```

要观察反复关闭后是否还占用资源，可另跑一次长循环。每轮都筛选、退格、重新输入并确认新会话。脚本在第 5 轮、每 100 轮和最后一轮分别读取关闭后的进程计数器，等候选窗口销毁后再读一次。编辑器进程始终保持打开。

```powershell
python -B tests/harness_commands.py target/release/cyberhand-harness.exe --cold 1 --samples 5 --idle 1 --soak 500 --expect-reuse
```

X11 使用常驻 CLI 输入。`--cold-commands` 单独测试新进程，每次使用空的图形缓存目录，首次打开菜单时检查它已映射。普通模式单列第一个完整筛选周期，再按 `--samples` 统计后续周期的延迟与 CPU 时间。脚本还会验证编辑器焦点、筛选后在同一点单击，以及任务结束后需要再次确认。Wayland 使用 [内嵌菜单测试](../tests/harness_wayland.py)，环境要求同 [Wayland 测试](../tests/wayland.py)。它通过截图检查选中行、过滤、退格、确认和关闭，并在指定 `--idle` 时分别测量各状态的进程开销。

两套 Linux 测试都可以加 `--navigation 6`，在不滚动列表的情况下用上下键交替切换前两项。按每秒 30 和 60 键各运行 6 秒，记录实际耗时和 Harness 进程的 CPU 时间、常驻内存，再用截图检查高亮能否恢复原样。脚本统计已发送的按键数。处理较慢时多个按键可能合并到一帧。

X11 加上 `--navigation` 后还会单独测量候选文字可见的时间。在 `/ne` 和 `/new` 间连续切换，直到 CLI 截取的末行与对应状态的参考图一致。`pixel_p50_ms` 和 `pixel_p95_ms` 包括按键、等待、截图和 JPEG 编码。脚本随后连续输入 `/new` 并立即按 Enter，不等中间画面，逐次检查配置写入了不同的会话 ID。`confirm_p50_ms` 和 `confirm_p95_ms` 计时到读回新 ID 为止。开启 `--expect-reuse` 后还检查同一窗口内的忙碌提示与错拼提示确实不同。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 -B tests/harness.py target/release/cyberhand target/release/cyberhand-harness --xvfb --cold-commands --samples 20 --idle 5
xvfb-run -a -s "-noreset -screen 0 1600x900x24" python3 -B tests/harness.py target/release/cyberhand target/release/cyberhand-harness --xvfb --samples 30 --idle 5 --navigation 6 --expect-reuse
python3 -B tests/harness_wayland.py target/release/cyberhand target/release/cyberhand-harness --idle 5 --navigation 6
cargo test --release --locked -p cyberhand-harness --lib -- --ignored --nocapture measure_command_edits
cargo test --release --locked -p cyberhand-harness --lib -- --ignored --nocapture partial_editor_writes_match_fresh_rasters
```

**选区**　要验证 GTK 的隐藏选区窗口、中文选区、空选区和密码框，可以在安装了 GTK 3、AT-SPI 与 IceWM 的环境中单独运行[选区测试](../tests/harness_selection.py)。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- bash -e -c '
  icewm >/dev/null 2>&1 &
  sleep 1
  python3 -B tests/harness_selection.py target/release/cyberhand target/release/cyberhand-harness --xvfb
'
```

**待命开销**　要测量持续监听的 CPU、内存和实际上传量，可以运行[待命测试](../tests/harness_standby.py)。请在普通用户的独立测试环境中执行下列命令。私有音频服务只接收测试脚本生成的信号，回环接口分别返回闲聊和有效指令两种判定。测试核对实际送入模型的录音，不衡量语音识别的准确率。

```sh
(
  export PULSE_RUNTIME_PATH="$(mktemp -d)"
  export PULSE_SERVER="unix:$PULSE_RUNTIME_PATH/native"
  export PULSE_SOURCE=cyberhand_test_mic
  pulseaudio -n --daemonize=yes --use-pid-file=no --exit-idle-time=30 \
    --load="module-native-protocol-unix socket=$PULSE_RUNTIME_PATH/native" \
    --load="module-pipe-source source_name=$PULSE_SOURCE file=$PULSE_RUNTIME_PATH/mic.pcm format=s16le rate=16000 channels=1" &&
  xvfb-run -a -s "-noreset -screen 0 1600x900x24" dbus-run-session -- \
    python3 -B tests/harness_standby.py target/release/cyberhand-harness --seconds 1800
)
```

### 语音

在安装了 `Microsoft Huihui Desktop` 中文语音的 Windows 上，可以把相同的测试环境变量指向提供 `mimo-v2.6-flash` 的 Chat 接口，运行 `python tests/agent_live.py target/release/cyberhand.exe --live --voice`。脚本用系统语音离线合成随机编号，分别通过文件和 JSON Base64 发送语音指令，核对模型写入和读回的文件，再恢复会话，询问另一段普通录音中的编号。测试会向模型发送合成音频，无需麦克风。

要评估重叠语音，先在同时装有 `Microsoft Zira Desktop` 的 Windows 上运行 `python -B tests/agent_speech.py prepare 样本目录`，再把新生成的目录交给隔离测试机，执行 `xvfb-run -a python3 -B tests/agent_speech.py check 样本目录 target/release/cyberhand --live`。测试使用上述 Chat 环境变量，检查两种声音同时读出不同编号时的结果、普通附件中的指令、实际工具调用、工作目录和日志；即使编号答对，只要出现额外操作也会报错。**测试会产生请求费用**。请只使用自己生成的样本和可丢弃的环境：关闭 Shell 后，模型仍可调用文件和桌面工具。

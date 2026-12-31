# cyberhand-computer-use

`cyberhand-computer-use` 是可直接嵌入其他项目的 Rust 桌面操作库。通过同一个 `Computer` 可以获取截图、执行键鼠动作、操作无障碍控件并显示带标签的光标。进程内调用无需安装 CyberHand CLI、启动常驻服务或配置模型。

进程内浏览器使用 `browser::Browser::launch` 或 `Browser::connect`，通过稳定的标签 ID 获取 `Page`。先创建命名上下文再调用 `Browser::record_video`，该上下文之后打开的每个标签和弹窗会单独录制。用 `Browser::recorded_video` 保留对应的 `RecordedVideo`，等待 `close_context` 后可读出、另存或删除录像。未指定目录的临时录像随浏览器和最后一个录像句柄一起释放。需要用户提供目标浏览器，见[浏览器指南](https://github.com/MoYeRanqianzhi/CyberHand/blob/main/docs/browser.md)。

用 `BrowserServer::launch(launch, ServerOptions::default())` 启动本机 WebSocket 服务。将 `ws_endpoint()` 只交给受信任的客户端。每个连接独立创建上下文，断开时释放。需要共享已有页面时，在 `Browser` 上调用 `bind(title, options)`，默认使用本机管道。调用 `unbind()` 断开客户端并保留原浏览器。服务实现了 Playwright 1.67 的部分通道协议，覆盖上下文、页面、框架、定位、输入、求值、句柄、截图、对话框和存储。未实现的远程方法返回错误。

C 或其他语言宿主可以单独构建 [C ABI、头文件和示例](https://github.com/MoYeRanqianzhi/CyberHand/tree/main/crates/computer-use-ffi)。该接口直接调用本库，支持内存截图、连续取帧以及从另一个线程取消操作。

从源码构建需要 Rust 1.95 或更高版本、C 和 C++ 编译器、CMake 和 Perl。在 x86、x86_64 上还需要 NASM 编译 SIMD 指令。请将这些工具加入 `PATH`，并确保 CMake 支持本机工具链。Windows 可以使用 Git 自带的 Perl。libjpeg-turbo、libaom 和 Rust VP9 编码器静态链接，运行时无需另装编解码器。

用 MSVC 将本库嵌入其他项目时，请在宿主工作区的 `.cargo/config.toml` 中让 Rust 与 libjpeg-turbo 使用相同的静态 C 运行库，避免链接器报告 `LNK4098`。下面的 x64 配置还会在 CMake 自动选择 Visual Studio 且缺少优化参数时，为 JPEG 的 Release 构建补上速度优化。已有自定义工具链的项目可在自己的工具链中核对这些参数。

```toml
[target.'cfg(all(windows, target_env = "msvc"))']
rustflags = ["-C", "target-feature=+crt-static"]

[env]
CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc = { value = "crates/computer-use/msvc-jpeg.cmake", relative = true }
```

把两处 `crates/computer-use` 改为相对于宿主工作区根目录的源码路径。切换工具链后，已有的 CMake 缓存可能仍沿用原来的参数。可用 `cargo build --release --target-dir target/msvc-release` 在新目录中构建，检查 libjpeg-turbo 的 `CMakeCache.txt` 中 `CMAKE_C_FLAGS_RELEASE` 是否包含 `/O2`。

保留 Windows x64 的 MSVC 目标并改用 Clang 编译原生代码时，可在装有 Ninja 和 `clang-cl` 的 x64 开发者 PowerShell 中从仓库根目录构建 CLI。CMake 首次配置 JPEG 时会读取 `CC`。只设置带目标后缀的变量，仍可能选中 `cl.exe`。请在新的构建目录中核对 `CMAKE_C_COMPILER` 指向 `clang-cl.exe`。

```powershell
$env:CC = $env:CC_x86_64_pc_windows_msvc = "clang-cl"
$env:CXX = $env:CXX_x86_64_pc_windows_msvc = "clang-cl"
$env:CMAKE_GENERATOR_x86_64_pc_windows_msvc = "Ninja"
cargo +stable-x86_64-pc-windows-msvc build --release --locked --target-dir target/clang-release --bin cyberhand
```

在 Windows x64 上也可以用 MinGW-w64 GCC 编译核心库的原生 JPEG 代码。Rust 部分仍由 `rustc` 编译。安装 `stable-x86_64-pc-windows-gnu` 工具链，将 GCC、CMake、Ninja 和 NASM 加入 `PATH` 后，可在仓库根目录用 PowerShell 测试核心库。

```powershell
$env:CC_x86_64_pc_windows_gnu = "gcc"
$env:CMAKE_GENERATOR_x86_64_pc_windows_gnu = "Ninja"
$env:X86_64_PC_WINDOWS_GNU_TURBOJPEG_SOURCE = "vendor"
$env:X86_64_PC_WINDOWS_GNU_TURBOJPEG_STATIC = "1"
cargo +stable-x86_64-pc-windows-gnu test --release --locked --target-dir target/gcc-use -p cyberhand-computer-use --lib
```

可在新目录的 libjpeg-turbo `CMakeCache.txt` 中核对 `CMAKE_C_COMPILER` 指向 `gcc.exe`、`WITH_SIMD` 为 `ON`。上述命令只构建并测试核心库。Windows 单文件 CLI 的发布目标仍为 MSVC。

macOS 14 及以上版本使用 ScreenCaptureKit、Quartz 和辅助功能接口，按功能申请[系统授权](../../docs/install.md#macos-权限)。坐标以显示器的实际像素计。需要显示光标或批注时，GUI 宿主保留 AppKit 主线程事件循环，在工作线程调用库。命令行宿主可在主线程调用 `desktop::run_with_appkit(|| ...)` 包住同步入口，在线程内创建并使用运行时和桌面对象。此函数只在 macOS 上导出。

Windows 需要交互式桌面。Linux 的 X11 后端需要 XTEST，停止快捷键使用 XInput 2.1，绘制光标还需要 SHAPE 和 XFixes 4。

Linux 可调用 `desktop::is_wayland()` 查询当前选择的后端。显式的 `XDG_SESSION_TYPE=wayland` 或 `x11` 优先，否则根据 `WAYLAND_DISPLAY` 选择。此查询不会打开显示连接或申请权限。

- GNOME、KDE 等桌面通过 XDG ScreenCast、RemoteDesktop 门户和 PipeWire 授权。请选择目标显示器，单独读屏无需键鼠权限。当前支持 PipeWire ClientNode 6、激活区版本 1 和共享内存中的 32 位 RGB 帧。缩放屏幕也使用截图像素坐标。门户提供 `mapping_id` 时，缩放屏幕上的指针操作或无键盘座席的首次按键会连接该授权的 EIS 输入通道，后续键鼠输入复用该通道。若输入区域无法唯一匹配，将拒绝定位。
- 在支持对应协议的 wlroots 合成器上，读屏直接使用输出图像源和 `ext-image-copy-capture-v1`，或使用 `wlr-screencopy-unstable-v1`。输入使用同一座席上的虚拟指针与键盘。不具备这些协议时需要桌面门户提供对应能力。
- Wayland 使用系统指针，不显示自绘光标或标签。`cursor.required` 要求显示浮层，开启后无法在 Wayland 启动任务。用户仍能使用物理输入设备。键盘输入前确认焦点。键盘动作完成只表示已发送按键，宿主应核对目标内容。
- 通过桌面门户发送 `desktop::Action::Text` 时，整段文本仅限可打印 ASCII、Tab 和换行。含其他字符时，发送按键前即报错。原生虚拟键盘支持独立的 Unicode 映射。输入文本不会切换输入法或使用剪贴板。

X11 宿主在已启用 XKB 的 `x11rb` 连接上，可用 `desktop::x11_key_symbols(&connection, group)?` 读取指定布局组的按键。每项包含一个键码以及普通、Shift 两级的键符号，0 代表未分配。订阅新的键盘、键位映射和活动组变化后再刷新，避免热键沿用旧布局。

```toml
[dependencies]
cyberhand-computer-use = { path = "crates/computer-use" }
tokio = { version = "1", features = ["macros", "rt"] }

# MSVC 下避免 CMake 的 Debug 配置为 JPEG 另选一套调试运行库。
[profile.dev.package.turbojpeg-sys]
opt-level = 3
debug = false
```

## 进程内调用

若宿主同时服务多个对话，用 `Request::for_caller(action, options, caller)` 按请求传入带来源前缀的调用方标识。可用 `session::caller` 从当前对话专属的环境键值生成。这个入口忽略进程环境中的会话标识。没有调用方标识时，显式传 `options.session` 才能恢复，防止共享目录内串到另一个对话。普通单用户进程可以直接用 `Request::new`。

在启用了时间和 I/O 的 Tokio 运行时中使用。单次操作创建一个 `Computer` 即可。连续操作时在同一线程上复用它，可保留桌面连接及短期光标资源。下面的示例先截主屏，再在同一任务下截取该屏左上角的 32×32 像素，JPEG 只在内存中传递。

```rust
use cyberhand_computer_use::{Action, Computer, Options, Request, config, desktop::Region};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let computer = Computer::new(config::home()?)?;
    let request = Request::new(Action::Screenshot, Options::default())?;
    let frame = computer.execute(request).await.into_result()?;
    println!("{} bytes", frame.jpeg.ok_or("missing screenshot")?.len());

    let options = Options {
        session: Some(frame.info["session"].as_str().ok_or("missing task")?.to_owned()),
        display: Some(frame.info["display"].as_str().ok_or("missing display")?.to_owned()),
        ..Options::default()
    };
    let area = Region { at: [0, 0], size: [32, 32] };
    let request = Request::new(Action::ScreenshotRegion(area), options)?;
    let tile = computer.execute(request).await.into_result()?;
    assert_eq!(tile.info["origin"], frame.info["origin"]);
    assert_eq!(tile.info["width"], 32);
    assert_eq!(tile.info["height"], 32);
    println!("{} bytes", tile.jpeg.ok_or("missing tile")?.len());
    Ok(())
}
```

通过 `Action::Coordinate(desktop::Action::Click { at: [x, y], button: desktop::Button::Left })` 使用坐标动作。`Response::into_result()` 只把 `status: error` 转成 `Err`，用户停止仍会返回 `Ok`。收到响应后先检查 `response.user_stopped()`，为真时丢弃剩余动作，等用户明确允许后再继续。

需要宿主取消时，用 `desktop::Cancellation::default()` 创建信号，传给 `computer.execute_cancellable(request, &signal).await`。可把信号克隆到其他线程调用 `cancel()`。取消后 `response.cancelled()` 为真，回执为 `handoff` 和 `cancelled`，与用户的物理停止键分开。已发出的操作无法撤回，同步系统调用可能先完成，收到回执前不要重试。信号永久有效，下一次操作应创建新信号。

`Computer::execute` 每次创建或恢复任务时从 `config.json` 读取 `stop`。Windows、macOS 和 X11 在 `Action::Coordinate` 和 `Action::Accessibility` 期间监听快捷键。单独截图、枚举显示器或窗口、查询指针、读取整棵控件树时不监听。可见的屏幕批注独立监听，直到撤下。默认 `{"keys":["esc","esc"],"interval_ms":400}` 要求在 400 毫秒内按两次 Esc，中间必须松开。也可配置其他有序单键序列。只排除 CyberHand 自己发出的按键。鼠标移动不会终止操作。

Wayland 没有全局停止快捷键，也无法检查所有物理按键。请提供显式取消入口。取消授权、撤销共享或在操作期间观察到指针偏离预期轨迹时，库会交还控制。指针追踪取决于光标元数据，不应当作唯一的停止手段。

用户停止时，`info["status"]` 为 `handoff`，`info["reason"]` 为 `user_stop`，`info["message"]` 可直接交给上层。已经送出的动作可能稍后才生效。检查 `info["cleanup_errors"]` 中的 `release_key`、`release_button`、`restore_layout`、`hide_cursor`、`close_cursor` 和 `session`，各项只在对应清理失败时出现。若含有 `session` 错误，应停止向该日志追加内容。

自建多步循环时，用 `let result = task.operator.run_until_stopped(&stop, work).await;` 监听整个循环。移除监听器后还会检查一次停止信号，覆盖动作和停止同时完成的情况。用户停止时，返回的错误可用 `error.is::<desktop::Takeover>()` 识别。监听器初始化失败和普通操作错误应按错误处理。

同一批操作需要连续控制时，先用 `Computer::begin` 取得任务，再调用 `task.perform_batch(actions, &stop, &mut info).await`。坐标操作要用 `Options.display` 选屏，或给 `begin` 传入目标以选中主屏。一次最多 32 个同类输入动作，可在末尾追加截图或控件树观察。指针位置与显示器列表需要单独查询。批次会先检查动作格式、坐标和按键，再在同一把输入锁下依次操作。此方法会结束任务，默认释放控制权，返回可选的 JPEG 字节。即使报错也要检查 `info["executed"]`，它包括已完成的观察。停止时检查 `info["reason"]`，不要重放整批操作。

需要在多次 `begin` 之间持续显示坐标光标时，用 `Computer::new(home)?.with_continuous_pointer()` 创建本次运行专用的控制器。Windows、macOS 和 X11 的可见坐标光标会保留物理输入锁，下一批操作沿用原窗口。Wayland 下同一次运行的任务可以复用门户授权，等待期间释放输入锁。各批次仍独立选择会话、屏幕和目标。宿主应在等待期间持续监听停止信号。任务结束或交还控制时，先取消未完成的操作，再调用 `computer.release_pointer()?` 或释放控制器。单次 `Computer::execute` 不会延长光标的生命周期。

需要在同一应用的多次运行之间复用授权时，在 Wayland 启动时调用一次 `let access = desktop::WaylandAccess::request()?`，保留它并为各次运行创建 `Computer::new(home)?.with_wayland_access(access.clone())`。此接口同时申请屏幕和输入权限，原生协议足够时跳过门户。调用立即返回，桌面操作在申请完成后才获取输入锁。用 `access.status()` 读取 `desktop::WaylandStatus`。取消、失败或撤销后，同一份授权不会重试。所有持有者和读取器释放后共享结束。授权仅保存在内存里，请勿把它交给其他 IPC 客户端。独立调用 `desktop::pointer()` 或 `ScreenCapture::open()` 不使用控制器的授权。

一个宿主需要跨任务或在两次桌面调用之间监听时，可以将 `computer.listen(&stop, token.clone())` 和宿主工作一起轮询。它也能观察连续操作之间的 Wayland 授权撤销。每个监听器使用独立的 `desktop::StopToken::default()`。它无需占用桌面或维持光标。收到停止信号时令牌失效并返回 `desktop::Takeover`，宿主应取消相关任务。释放监听器后再检查一次 `token.check()`，以免漏掉与工作同时结束的停止事件。

若 `work` 的输出是 `anyhow::Result<()>`，调用 `task.finish(result, &mut info).await?`。若输出带有返回值，先保存需要的值，再传入 `result.map(|_| ())`。`finish` 将用户停止写入 `info` 并返回 `Ok(())`，因此还要检查 `info["reason"]`。若停止后需要保留会话写收尾说明，可在识别出 `desktop::Takeover` 后改用 `let session = task.interrupt(&mut info);` 释放桌面并保留会话。

阻塞工作线程可以持有 `task.operator.stop_token()`，在执行写入等操作前调用 `check()`。已经进入系统或应用的调用可能无法撤回。

### 屏幕批注

`annotation::Board` 在进程内持有绘图线程、透明窗口和撤回记录。宿主为每个对话分配一个小写、带连字符的 UUID。克隆同一个 `Board` 给不同控制器可以共用窗口，图层名和笔迹 ID 只在对应对话里解析。批注不持有物理输入锁，鼠标点击会穿透到下方应用。

```rust
use cyberhand_computer_use::{
    annotation::{Board, Edit, Kind, Picture},
    config::Stop,
};

async fn pin(
    board: &Board,
    conversation: &str,
    display: &str,
    jpeg: Vec<u8>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut image = Edit::new(Kind::Image);
    image.points.push([120, 80]);
    image.layer = Some("details".into());
    image.data = Some(Picture::new(jpeg)?);
    image.scale = Some(2.0);
    let result = board.apply(conversation, Some(display), vec![image], &Stop::default()).await?;
    Ok(result["results"][0]["id"].as_str().ok_or("missing image ID")?.to_owned())
}
```

也可用 `Computer::new(home)?.with_annotations(board.clone())` 接收 `Action::Annotate(Vec<Edit>)`。指定 `Options.session` 时用该 UUID 定位内存中的画面，不要求存在同名日志。没有指定时按桌面会话规则创建或恢复。`Board::apply` 的显示器参数为 `None` 时使用全桌面坐标，指定 ID 后使用屏内坐标。`Kind::List` 单独调用，返回图层、可见性、显示器和局部坐标。

- 宿主界面通过 `board.inspect(conversation, Some("details")).await?` 一次读取会话摘要与指定图层的笔迹，包括 ID、类型、显示器、屏内起止坐标、文字和贴图尺寸，不复制图片和完整路径。传入 `None` 只取摘要。清空后总览会略去没有暂存的会话，仍可按 UUID 查询保留的撤回记录。会话不存在时返回 `None`。
- `Move` 和 `Copy` 用 `id`、`ids` 或 `layer` 选择笔迹，`delta` 指定偏移。复制可用 `to_layer` 新建目标层。回执 `results[i].strokes` 给出原 ID 和新 ID。`Delete` 删除笔迹，重画时传 `id` 可替换原笔迹。`Erase` 只影响同一层较早的笔迹。`Undo` 和 `Redo` 在当前隔离区内工作。
- 一批最多 256 条编辑，全部校验后显示。每个画板最多容纳 32 个隔离区，每区最多 32 层、1024 笔、32768 个点、64 步撤回与 8 次暂存。贴图采用 PNG 或 JPEG，每批文件总计最多 8 MiB，单图最多 16,777,216 像素。复制共享已解码像素。整个画板为图片保留最多 128 MiB 像素数据，解码期间可临时多用 64 MiB。空间紧张时只回收当前隔离区最旧的撤回记录，回执提供 `undo_evicted`。
- `Board::stop_events` 可在第一次绘制前订阅用户停止通知。`safety_stop()` 使尚未完成的编辑失效，撤下所有图层并暂存持久笔迹。激光和限时笔迹不进历史。应由用户通过 `Restore` 恢复空画面。跨隔离区的 `overview()`、`stash_all()` 和 `restore_all(&stop)` 留给可信的宿主界面。Wayland 需要 layer-shell，宿主必须提供显式停止入口。
- `Board::set_painter` 接受处理预乘 RGBA 的函数。`Frame::pictures` 是帧内贴图矩形，可用于保留图片颜色。默认截图和视频包含可见批注。若宿主需要临时隐藏本画板，可在采集前用 `let guard = board.hide_for_capture(None).await?;`，取得像素后 `drop(guard);`。最后一个读取者释放后恢复显示。该操作会短暂影响用户看到的画面，连续录屏时请避免逐帧切换。

最后一个画板句柄释放时，窗口和全部历史一同释放。无需 CLI、后台服务或模型。更完整的操作示例见[屏幕批注指南](https://github.com/MoYeRanqianzhi/CyberHand#屏幕批注)。

### 连续拖动和绘画

用一个 `Stroke` 请求完成一笔。指针到达首点时按下按钮，依次经过各点，在末点松开。下面的轨迹画出一个三角形。

```rust
use cyberhand_computer_use::{Action, desktop::{self, Button}};

let triangle = Action::Coordinate(desktop::Action::Stroke {
    points: vec![[100, 100], [250, 100], [250, 250], [100, 100]],
    duration_ms: 600,
    button: Button::Left,
});
```

将该动作传给 `Request::new`。每笔接受 2 至 2,048 个点，相邻点平分时长，至少每段 4 毫秒，整笔最多 60 秒。相邻两点相同可保持按下并暂停移动。路径在落笔前检查，超出选定显示器或跨越显示器间空隙时会报错。取消、用户接管或检测到目标显示器变化时会释放按钮。先检查画布，再决定如何继续。

系统繁忙或等待用户松键时，实际时长可能超过设定值。X11 每次确认指针移动后，至少间隔 2 毫秒再发送下一次移动，避免把积压的拐点集中在同一毫秒发出。应用仍可能合并来不及处理的事件。画复杂路径时可延长每段时间，再按截图核对结果。

`desktop::Action::Double` 和 `desktop::Action::Drag` 同样支持 `Button::Left`、`Button::Middle`、`Button::Right`。用 `desktop::Action::Scroll { dx: 0, dy: 3, at: Some([800, 400]) }` 定点向下滚动三步，传 `at: None` 在当前指针位置滚动。

组合手势用 `Modified` 包住一次点击、双击、拖动、绘画或滚动。修饰键只覆盖这次手势，结束或取消时逆序释放。长按键盘用 `Hold`，长按鼠标用首尾同点的 `Stroke`。

```rust
use cyberhand_computer_use::{Action, desktop::{self, Button, Modifier}};

let select_more = Action::Coordinate(desktop::Action::Modified {
    modifiers: vec![Modifier::Ctrl],
    action: Box::new(desktop::Action::Click { at: [300, 420], button: Button::Left }),
});
let extend = Action::Coordinate(desktop::Action::Hold {
    key: "shift+end".into(),
    duration_ms: 120,
});
```

### 选择显示器

`desktop::displays()?` 返回当前显示器列表。通过 IPC 时可发送 `Action::ListDisplays` 并读取 `info["data"]["displays"]`。枚举不创建任务，也不申请物理输入锁。

`desktop::pointer()?` 返回系统指针的全桌面坐标和所在的 `Option<Display>`。Wayland 可能需要屏幕共享授权。如果合成器没有提供可见指针的位置，查询会报错。X11 根窗口的空隙可能没有对应屏幕。通过 `Action::Pointer` 可在其他任务操作鼠标时读取 `info["data"]["at"]`，不会启动任务。指定 `Options.display` 后返回该屏的局部坐标，指针在其他屏幕时会报错。

处理坐标请求时，在消费 `Response` 前检查 `response.user_stopped()` 和 `response.pointer_notice()`。后者返回 `Option<desktop::PointerNotice>`，成功和出错时都可能出现。复用同一桌面会话时，`previous`、`actual`、`target` 均用全桌面物理像素，`actual` 指检测到变化时的读数。指针移动不触发停止。遇到 `InputError::PointerBusy`、`PointerMoved`、`PointerUnreachable` 或 `FocusChanged`，请检查已发送的输入和当前目标，再决定如何继续。

直接使用 `Desktop` 时，在向决策方交付新画面时调用 `observe_pointer()`，不要为后台丢弃的帧更新基准。每批动作后用 `Desktop::take_pointer_notice()` 或 `Operator::take_pointer_notice()` 取出合并后的提示。`PointerNotice::receipt()` 生成与 CLI 一致的 JSON。无障碍操作不采样系统指针。

默认截主屏，指针使用可跨屏的全桌面物理坐标。截图结果的 `display`、`origin`、`width` 和 `height` 描述图片在桌面中的位置。主屏原点也可能偏离 `[0, 0]`。传入 `Options { display: Some(output.id.clone()), ..Options::default() }` 可将截图和指针动作绑定到同一块屏幕，坐标从该屏左上角开始。每个请求独立选屏，恢复任务不会恢复屏幕选择。选屏不改变键盘焦点。

`Display::contains` 接受全桌面坐标，`Display::desktop_point` 将屏内坐标转换为全桌面坐标，`Display::local_point` 执行逆向转换。两种转换均拒绝超出该屏的点。已经通过 `Options.display` 指定屏幕时，直接传入图像坐标即可。X11 缺少 RandR 1.5 时只提供根窗口这一块逻辑屏幕。

在 `Options` 中传入 `smooth_pointer: Some(true)`，系统鼠标会在按键前平滑移动到目标。传入 `Some(false)` 即时定位，省略时采用 `config.json` 的 `cursor.smooth`，默认关闭。直接使用 `Desktop` 时调用 `set_smooth_pointer(true)`。移动可能触发悬停，拖拽及笔画的按下时长保持原值。起点未知、起点在指定屏幕外或直线跨过显示器间隙时直接定位。Wayland 多屏需要显式选屏。取消移动会跳过尚未开始的点击。

局部截图使用 `Action::ScreenshotRegion(desktop::Region { at: [120, 80], size: [640, 360] })`。默认将 `at` 解释为全桌面坐标，指定 `Options.display` 时改用屏内坐标。矩形需要完整落在一块显示器上。返回的 `origin` 始终是图片左上角的全桌面坐标，`width` 和 `height` 是实际图像尺寸。使用局部截图中的点操作时，先加上截图偏移。

`Action::ListWindows`、`Action::Snapshot` 和 `Action::Accessibility` 在进程内直接使用 Windows UI Automation、macOS 辅助功能或 Linux AT-SPI。Linux 需要用户会话总线和桌面无障碍服务，D-Bus 客户端库随本包编译。在 X11 上，`Action::Accessibility` 的停止监听还需要 XInput 2.1 和 XFixes。无障碍操作不注入键鼠事件。

从 `info["data"]["windows"]` 中取得窗口 `id`，通过 `Options.window_id` 指定快照目标。操作控件时将快照的任务 ID 传入 `Options.session`，使用 `info["data"]["nodes"]` 中的完整 `ref_id`。每个任务仅保留最新快照的引用。控件不可用或身份改变时重新观察，避免重复提交已经生效的动作。

`Request::new` 根据动作自动设置 `Options.input`。按角色、名称子串或焦点过滤时，将 `access::Action::Find(access::Query { role: Some("textfield".into()), ..Default::default() })` 包在 `Action::Accessibility` 中。它会生成一批新引用。要核验一次修改，传入 `access::Action::Read { r#ref: id }`，从 `info["data"]["node"]` 读取最新属性，其他引用仍然可用。

Windows、macOS 和 X11 支持使用 `access::Action::Focus { r#ref: id }` 在前台窗口内聚焦控件。Wayland 无法核验按键状态，因而会拒绝此操作。它和坐标操作共享输入锁，等待中的原生调用结束前不会提前释放锁。用 `access::Action::Select { r#ref: id }` 选择列表项，多选列表会保留已有选项。两种操作都要核验应用报告的最终状态。

### 连续读取原始帧

需要自行编码或分析像素时，在采集线程上创建 `let mut screen = cyberhand_computer_use::desktop::ScreenCapture::open()?`。先取 `screen.size()`，再重复调用 `screen.frame()?`。返回的借用切片按从上到下、每像素四字节 BGRA 排列，第四个字节不用作透明度。下一帧会复用采集内存，需要长期保存时请自行复制。显示尺寸变化后重新打开采集器并更新坐标范围。

这个接口只读屏幕，不申请物理输入锁，不加载模型或启动编码器。`ScreenCapture::open()` 采集主屏，`ScreenCapture::for_display(&output)` 采集 `desktop::displays()` 中选定的屏幕。布局变化导致采集失败时，重新枚举并打开采集器。Windows 使用可复用的 DIB。X11 优先使用 MIT-SHM 共享内存，无法共享时使用原生 GetImage。

macOS 宿主可在启动时调用 `ScreenCapture::request_access()?` 提前申请录屏权限。它只检查或请求当前进程的权限，不采集画面。未授权时返回包含设置路径的错误。Harness 在创建桌面实例前调用它，其他宿主可自行决定申请时机。

macOS 上需要绘制透明窗口背景时，在 AppKit 主线程用 `desktop::WindowBackdrop::open(window_number)?` 传入本进程的 `NSWindow.windowNumber`。窗口可见时，ScreenCaptureKit 会排除宿主自身，背景变化会请求重绘内容视图。重绘时调用 `poll()`，收到 `BackdropUpdate::Frame(frame)` 后按 `frame.size()` 和 `frame.stride()` 读取 `frame.bgra()`，用完立即释放帧。收到 `Clear` 或错误时丢弃旧图，`Unchanged` 时可继续使用当前图。窗口隐藏时停止取样，释放 `WindowBackdrop` 后也会移除窗口监听。大窗口可能降低取样分辨率，精确定位请使用 `ScreenCapture`。

Wayland 的 `ScreenCapture` 保留已授权的 PipeWire 视频流或复用合成器共享内存缓冲区。门户下，`frame()` 返回最近的完整帧，同一画面可能被读取多次。读屏和输入需要共用一次授权时，在操作循环内先调用 `desktop.authorize_input().await?`，再用 `let source = desktop.capture_source().await?` 取得 `desktop::CaptureSource`。将它传给采集线程，在该线程调用 `let mut screen = source.open()?`。只读时跳过 `authorize_input`。取消申请会关闭等待中的授权请求。所有读取器和授权持有者释放后，共享会话结束。

需要独立持有整屏数据时，`desktop::Desktop::pixels()` 同步返回所选显示器的 BGRA 字节，每次都返回独立的 `Vec<u8>`。连续读取时，X11 复用连接和共享内存，Windows 复用 DIB，在同一显示器上读到第四帧时按下述面积条件尝试 DXGI。采集线程与 JPEG 截图共用两个名额，空闲 500 毫秒后释放。名额用尽时直接在当前线程读取一次。只在下一帧到来前使用像素时，`ScreenCapture::frame()` 可以省去复制。

在 Windows 上持续读取大图时，可在采集线程上调用一次 `screen.prepare_stream()`。区域至少有 200 万像素且覆盖所选屏幕的 75% 时，库会异步初始化 DXGI 和 D3D11。初始化期间仍可调用 `frame()`。直接借用紧密排列的映射，行尾带填充时只复制有效像素。若没有取得本次请求之后提交的新画面，或驱动不支持桌面复制，会改用 GDI 读取。此路径会在宿主中加载图形驱动，增加活动时的内存开销。只取少量截图时可以省略这一步。

`ScreenCapture::for_region(&output, region)` 返回指定矩形的像素。Wayland 合成器可能提供整块输出，由库裁切。此底层接口的 `region.at` 始终使用全桌面坐标。若已有屏内坐标，用 `output.desktop_point([x, y])?` 转换。每次读取都会核对原显示器的身份和布局。

用 `desktop::jpeg(data, size)?` 将一帧编码为质量 85、色度采样 4:2:0 的 JPEG。下面的命令用相同的合成图比较两种编码器的耗时、输出大小和 RGB 平均绝对误差。它无需桌面，只测编码耗时，不包括屏幕采集和 IPC。

```sh
cargo test --release -p cyberhand-computer-use --test capture compare_jpeg_codecs -- --ignored --nocapture --test-threads=1
```

在同一个 `Computer` 上连续截取同一显示器时，可以改变截图位置和尺寸。采集线程每次校验整个矩形。尺寸不变时复用原生画面缓冲区、JPEG 编码器和编码输出缓冲区。改变尺寸时重新建立编码状态，Windows 同时释放原尺寸的位图和纹理。X11 保留连接，在共享内存不足时扩容。整屏和细节交替出现时，小图只用缓冲区的开头。连续两次读取都空出超过 4 MiB 时，按当前尺寸收缩。

采集线程空闲 500 毫秒后退出。每个进程最多保留两个采集线程，包括请求取消后仍在完成编码的线程。返回的压缩数据由 Rust 独立持有，编码器可以立即处理下一帧。

多核机器上的大图截图按 16 行像素的整数倍分段，末段可短于 16 行。各线程分别处理一组相邻分段，合计最多 4 个线程（含采集线程）。各段来自同一次读屏，按 JPEG 重启标记拼成一张图。辅助线程在编码结束前退出。小图和单核环境沿用单线程路径。两种路径的质量和色度采样相同，解码像素一致，压缩字节可能不同。单独调用 `desktop::jpeg` 仍为单线程编码。

每次请求都会重新校验显示器并读取当前画面。某段连续三次编码长度相同时，采集器可以保留该段最后一帧的参考像素。较大的分段优先压缩连续相同的整行，也可以按 96 像素一组记录连续同色区域，或按 16 像素一组记录与上一行相同的部分。采集器先统计各方案所需的空间，压缩到原大小的一半时停止尝试，只复制选中方案需要保留的像素。连同索引节省至少四分之一时才使用压缩表示。

下次读屏时，先核对保留的数据，再将省略的部分与新画面中的前一行或前一个像素比较。只有整段逐字节一致才复用对应的 JPEG。任一字节变化都会释放该段参考数据并重新编码。

在支持 AVX2 的 x86-64 机器上，建立和核对同色区域时先检查末像素，再将前一个 BGRA 像素广播到向量寄存器，用 Rust 的 AVX2 内建函数每次检查 128 字节。核对重复列时，每段只检测一次 AVX2 支持。Windows x64 对长块也使用向量比较。Linux 只在列索引中对不超过 256 字节的区间使用专门的比较，较长区间沿用标准切片操作。缺少 AVX2 时走通用路径。JPEG 编解码器自带的 NASM 汇编另行编译。

参考像素和重复范围表合计每段最多 4 MiB，每个采集器最多 16 MiB。原始画面超过整帧预算时，每组最多保留 4 MiB，并按分辨率选择分段高度，减少静止时仍需编码的行数。画面有变化时，同组其他静止分段可以使用释放的空间。参考数据随空闲采集线程一起释放。

Windows 的连续 JPEG 截图先用 GDI。若同一采集器的 JPEG 字节数连续两次变化，下一次请求会按 `prepare_stream()` 的面积条件尝试启用 DXGI。这样能减少静止桌面和短序列加载显卡驱动的开销。不同画面也可能编码为相同长度，此时会推迟加速。

默认的 `Computer` 和自行托管的 `Server` 都在进程内采集，不会重新启动宿主程序。Windows 可能在释放 GDI 对象后仍保留部分共享桌面映射。独立 CLI 的常驻服务将大图采集放在同一二进制的短时子进程中。在同一轮连续截图中切换显示器或改变截图尺寸时，服务复用子进程，重新绑定采集器并丢弃上一块屏幕的编码状态。子进程空闲退出时释放共享映射。

用下列命令分别测量编码器复用、分段编码、原生采集、进程内整屏截图和局部截图。后三项需要交互式桌面。复用测试交错测量两条路径并逐帧核对 JPEG 字节。分段测试分别测量整帧变化、顶部或底部 32 行变化、静止画面、带留白的文档、局部编辑和带渐变侧栏的画面。每组预热 4 帧后取 40 帧。输出的 `retained_bytes` 是最后一帧后保留的参考数据大小，不含编码器和 JPEG 输出。局部截图测试比较固定位置、交替移动和移动时同时改变宽高三种情况，单独报告每轮首次请求的耗时。

```sh
cargo test --release -p cyberhand-computer-use --lib measure_jpeg_reuse -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --lib measure_jpeg_bands -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --test capture measure_capture_stages -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --test capture measure_screenshots -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --test capture measure_moving_regions -- --ignored --nocapture --test-threads=1
```

对比参考像素检查的实现时，在同一台机器上交替运行两个版本的 `measure_jpeg_bands`，比较相同分辨率下的 `bands` 行。`change=panel` 包含可复用的长同色区间，`change=all` 每帧改变整张图。再用 `measure_screenshots` 核对包含读屏的总耗时。源码仓库中的 [AVX2 实测报告](../../docs/jpeg-avx2.md) 给出了手写汇编与 Rust 内建函数的逐帧对照、适用范围和复测示例。

在隔离的 X11 桌面上，可以分别测量启动输入设备及停止监听、建立采集连接及读取首张 320×200 原始画面的开销。每项测 240 次，每次都重新连接并释放资源，不注入输入。给 Xvfb 添加 `-extension MIT-SHM` 或 `-extension RANDR` 可核对缺少相应扩展时的行为。

```sh
xvfb-run -a -s "-noreset -screen 0 1600x900x24" \
  cargo test --release -p cyberhand-computer-use --test capture measure_x11_connections -- --ignored --nocapture --test-threads=1
```

## 跨进程调用

可以自行托管服务，或连接同一桌面上由 `cyberhand use daemon start` 启动的服务。自行托管时，让一个进程在运行时线程上执行下面的程序。`serve` 会一直运行到收到停止请求或发生错误。它使用线程本地任务，适合直接在 `main` 中等待。

```rust
use cyberhand_computer_use::{config, ipc::Server};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = Server::bind(&config::home()?)?;
    server.serve().await?;
    Ok(())
}
```

在另一个进程中建立一次连接并复用 `Client`。每次等待响应后再发下一个动作。只在要关闭整个服务时调用 `client.stop().await?`。正常结束客户端时，直接释放 `Client` 即可。

```rust
use cyberhand_computer_use::{Action, Options, Request, config, ipc::Client};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::connect(&config::home()?).await?
        .ok_or("CyberHand service is not running")?;
    client.check_compatibility()?;
    if !client.can_execute() {
        return Err("CyberHand service is at capacity".into());
    }
    let request = Request::new(Action::Screenshot, Options::default())?;
    let frame = client.execute(request).await?.into_result()?;
    println!("{} bytes", frame.jpeg.unwrap().len());
    Ok(())
}
```

`Client::connect` 只有在找不到端点时才返回 `Ok(None)`。身份校验失败、消息格式不兼容或传输中断会返回错误。若后台可以握手但停止协议不兼容，`client.check_compatibility()` 会返回重启提示，`can_execute()` 为 `false`。仍可查询 PID 或调用 `client.stop()`。使用 CLI 管理服务时，先确认没有其他任务在运行，再依次执行 `cyberhand use daemon stop` 和 `cyberhand use daemon start`。

默认情况下，复用 `Client` 仍会逐次释放坐标光标和门户授权。Wayland 的 `client.keep_cursor().await?` 允许在此连接上复用授权，不能跨连接共享。

在 Windows、macOS 和 X11 上，要获得 CLI `use connect` 的连续显示效果，在提交动作前调用 `client.keep_cursor().await?`。首次显示光标后，等待期间仍会监听停止快捷键。查询指针、显示器、窗口和控件会保留已有光标。坐标光标始终跟随系统指针并保留物理输入锁。发送允许隐藏光标的坐标动作、切换到有目标的无障碍操作或释放 `Client` 都会让出坐标光标。

连续显示动作摘要时，同一坐标光标最多复用两张原生位图，用来切换动作和等待提示。每张的像素及 X11 轮廓数据上限为 256 KiB，超过上限仍正常绘制，绘制后不缓存。只有标签文字、颜色、按下状态、缩放比例和标签方向都匹配时才复用。Windows 在光标线程保留 DIB，X11 在显示服务器保留图像。退出摘要模式或释放坐标光标时清掉这两张缓存。

在等待下一条指令时使用 `client.next(queue.recv()).await?`，其中 `queue` 是宿主的 Tokio 消息接收端。返回 `ipc::Next::Input(Some(request))` 时可提交请求，`Input(None)` 表示输入结束。`ipc::Next::End(response)` 表示服务在等待期间主动终止了连接。检查停止原因并放弃后续操作。等待输入的 future 需要支持取消，收到最终结果时它会被丢弃。

取消已发出的请求会关闭这条连接，服务检测到断连后会中断后续操作并释放输入锁。已经送出的动作无法撤销。若响应丢失，应先检查桌面状态。

当 `response.user_stopped()` 为真时，`Client::can_execute()` 已转为 `false`，服务仅结束这条连接。宿主应丢弃尚未执行的动作，等用户允许后再连接。

## 任务、光标与信任边界

使用绝对路径指定本地状态目录。目录中的 `config.json` 可配置 `cursor.name`、`cursor.detail`、`cursor.enabled` 和 `cursor.required`。颜色、任务、光标标记都在该目录下。物理输入锁由同一用户的进程共享。保留光标期间仍会逐次释放任务日志的写锁，空闲时不采集屏幕。

独立任务用 `Computer::execute` 或 `execute_cancellable` 只截图，且光标策略允许实际关闭光标时，可同时持有共享读锁。显示坐标光标、输入、焦点变更、同一任务日志的写入仍然独占。多步 `begin` 会预留输入能力。不同进程同时取图可用 `cyberhand use --no-cursor screenshot`，先结束仍在持有系统指针的操作。

`Request::new` 在调用进程中解析会话选择。默认创建新任务，设置 `Options.resume` 可按外部 Agent 对话或工作目录恢复。显式指定 `Options.session` 的任务、指针查询和显示器枚举会跳过工作目录解析。复用控制器和复用任务相互独立。用 `Options.cursor_detail` 选择指针、名称、标题或摘要。坐标指针默认为黑色，无障碍指针按任务分色，可用 `Options.cursor_color` 指定 `#RRGGBB`。

要在等待期间更新标签，为每个指针创建一份 `cursor::Labels::default()`，调用 `labels.set(Some("Review"), Some("Budget"), Some("Reading totals"))` 后把 `labels.clone()` 传给 `Computer::begin_labeled`。传入目标使用完整任务历史，传入 `None` 使用批处理模式。其他线程可以调用 `set_name`、`set_title` 或 `set_summary` 更新单项，`set_summary(None)` 恢复自动动作摘要。标签遵守 `Options.cursor_detail` 和截图隐藏状态，更新不会移动指针、重放按下效果或创建额外窗口。

在 Windows、macOS 和 X11 上，嵌入方可用 `Computer::with_pointer_painter` 自绘坐标指针。传入 `fn(&mut cursor::PointerFrame<'_>)`，在真实指针位置周围调用 `frame.blend([x, y], [r, g, b, a])`。坐标为相对于热点的物理像素，正方向向右和向下，颜色为未预乘的 RGBA。可用范围为热点周围半径 32 个逻辑像素的正方形，按 `frame.scale` 缩放。用 `frame.elapsed` 和 `frame.press` 绘制高光和按下反馈，静止时停止刷新。回调在光标线程运行，应避免阻塞和文件读写。

核心库负责定位、标签、点击穿透、截图时隐藏和任务结束后恢复原指针。自绘只对这个控制器的坐标操作生效，遵守可见性设置。桌面无法进行透明合成时使用默认指针。

Windows 命名管道、macOS 登录会话内的 Unix 套接字和 Linux 抽象 Unix 套接字只服务本机同用户进程。拥有相同用户权限的其他程序也可能调用服务。只在受信任的桌面运行服务，保护好状态目录。IPC 不传递模型设置、程序路径或图片保存路径。截图以二进制 JPEG 返回，由接收方决定是否落盘。

## 许可

[MIT](LICENSE)

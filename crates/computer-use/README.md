# cyberhand-computer-use

`cyberhand-computer-use` 是可直接嵌入其他项目的 Rust 桌面操作库。通过同一个 `Computer` 可以获取截图、执行键鼠动作、操作无障碍控件并显示带标签的光标。进程内调用无需安装 CyberHand CLI、启动常驻服务或配置模型。

从源码构建需要 Rust 1.95 或更高版本、C 编译器和 CMake。在 x86、x86_64 上还需要 NASM 编译 SIMD 指令。请将这些工具加入 `PATH`，并确保 CMake 支持本机工具链。默认静态链接随包构建的 libjpeg-turbo，运行时无需单独安装 JPEG 编解码器。

用 MSVC 将本库嵌入其他项目时，请在宿主工作区的 `.cargo/config.toml` 中让 Rust 与 libjpeg-turbo 使用相同的静态 C 运行库，避免链接器报告 `LNK4098`。下面的 x64 配置还会在 CMake 自动选择 Visual Studio 且缺少优化参数时，为 JPEG 的 Release 构建补上速度优化。已有自定义工具链的项目可在自己的工具链中核对这些参数。

```toml
[target.'cfg(all(windows, target_env = "msvc"))']
rustflags = ["-C", "target-feature=+crt-static"]

[env]
CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc = { value = "crates/computer-use/msvc-jpeg.cmake", relative = true }
```

把两处 `crates/computer-use` 改为相对于宿主工作区根目录的源码路径。切换工具链后，已有的 CMake 缓存可能仍沿用原来的参数。可用 `cargo build --release --target-dir target/msvc-release` 在新目录中构建，检查 libjpeg-turbo 的 `CMakeCache.txt` 中 `CMAKE_C_FLAGS_RELEASE` 是否包含 `/O2`。

Windows 需要交互式桌面，Linux 需要 X11、XTEST，停止快捷键使用 XInput 2.1，绘制光标还需要 SHAPE 和 XFixes 4。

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

通过 `Action::Coordinate(desktop::Action::Click { at: [x, y], button: desktop::Button::Left })` 使用坐标动作。检查 `info["status"]`，收到 `handoff` 后应停止输入。不要自动重放可能已送达的操作。

`Computer::execute` 对每个操作单独读取 `config.json` 中的 `stop`。默认 `{"keys":["esc","esc"],"interval_ms":400}` 要求在 400 毫秒内按两次 Esc，中间必须松开。也可配置其他有序单键序列。只排除 CyberHand 自己发出的按键。鼠标移动不会终止操作。

用户按快捷键停止时，`info["reason"]` 为 `user_stop`，`info["message"]` 可直接交给上层。自建多步循环时，用 `Operator::monitor(&stop)` 与整个循环竞争，命中后取消循环并用 `let session = task.interrupt(&mut info);` 释放桌面。光标清理或日志写入失败会单独记入 `info["cleanup_errors"]`。若其中含有 `session` 错误，应停止向该日志追加内容，避免在不完整的记录后写入收尾说明。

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

`desktop::pointer()?` 返回系统指针的全桌面坐标和所在的 `Option<Display>`。X11 根窗口的空隙可能没有对应屏幕。通过 `Action::Pointer` 可在其他任务操作鼠标时读取 `info["data"]["at"]`，不会启动任务。指定 `Options.display` 后返回该屏的局部坐标，指针在其他屏幕时会报错。

默认截主屏，指针使用可跨屏的全桌面物理坐标。截图结果的 `display`、`origin`、`width` 和 `height` 描述图片在桌面中的位置。主屏原点也可能偏离 `[0, 0]`。传入 `Options { display: Some(output.id.clone()), ..Options::default() }` 可将截图和指针动作绑定到同一块屏幕，坐标从该屏左上角开始。每个请求独立选屏，恢复任务不会恢复屏幕选择。选屏不改变键盘焦点。

`Display::contains` 接受全桌面坐标，`Display::desktop_point` 将屏内坐标转换为全桌面坐标，`Display::local_point` 执行逆向转换。两种转换均拒绝超出该屏的点。已经通过 `Options.display` 指定屏幕时，直接传入图像坐标即可。X11 缺少 RandR 1.5 时只提供根窗口这一块逻辑屏幕。

局部截图使用 `Action::ScreenshotRegion(desktop::Region { at: [120, 80], size: [640, 360] })`。默认将 `at` 解释为全桌面坐标，指定 `Options.display` 时改用屏内坐标。矩形需要完整落在一块显示器上。返回的 `origin` 始终是图片左上角的全桌面坐标，`width` 和 `height` 是实际图像尺寸。使用局部截图中的点操作时，先加上截图偏移。

`Action::ListWindows`、`Action::Snapshot` 和 `Action::Accessibility` 在进程内直接使用 Windows UI Automation 或 Linux AT-SPI。Linux 需要用户会话总线和桌面无障碍服务，D-Bus 客户端库随本包编译。`Action::Accessibility` 的停止监听还需要 X11、XInput 2.1 和 XFixes。无障碍操作不注入键鼠事件。

从 `info["data"]["windows"]` 中取得窗口 `id`，通过 `Options.window_id` 指定快照目标。操作控件时将快照的任务 ID 传入 `Options.session`，使用 `info["data"]["nodes"]` 中的完整 `ref_id`。每个任务仅保留最新快照的引用。控件不可用或身份改变时重新观察，避免重复提交已经生效的动作。

`Request::new` 根据动作自动设置 `Options.input`。按角色、名称子串或焦点过滤时，将 `access::Action::Find(access::Query { role: Some("textfield".into()), ..Default::default() })` 包在 `Action::Accessibility` 中。它会生成一批新引用。要核验一次修改，传入 `access::Action::Read { r#ref: id }`，从 `info["data"]["node"]` 读取最新属性，其他引用仍然可用。

使用 `access::Action::Focus { r#ref: id }` 在前台窗口内聚焦控件。它和坐标操作共享输入锁，等待中的原生调用结束前不会提前释放锁。用 `access::Action::Select { r#ref: id }` 选择列表项，多选列表会保留已有选项。两种操作都要核验应用报告的最终状态。

### 连续读取原始帧

需要自行编码或分析像素时，在采集线程上创建 `let mut screen = cyberhand_computer_use::desktop::ScreenCapture::open()?`。先取 `screen.size()`，再重复调用 `screen.frame()?`。返回的借用切片按从上到下、每像素四字节 BGRA 排列，第四个字节不用作透明度。下一帧会复用采集内存，需要长期保存时请自行复制。显示尺寸变化后重新打开采集器并更新坐标范围。

这个接口只读屏幕，不申请物理输入锁，不加载模型或启动编码器。`ScreenCapture::open()` 采集主屏，`ScreenCapture::for_display(&output)` 采集 `desktop::displays()` 中选定的屏幕。布局变化导致采集失败时，重新枚举并打开采集器。Windows 使用可复用的 DIB。X11 优先使用 MIT-SHM 共享内存，无法共享时使用原生 GetImage。

在 Windows 上持续读取大图时，可在采集线程上调用一次 `screen.prepare_stream()`。区域至少有 200 万像素且覆盖所选屏幕的 75% 时，库会异步初始化 DXGI 和 D3D11。初始化期间仍可调用 `frame()`。直接借用紧密排列的映射，行尾带填充时只复制有效像素。若没有取得本次请求之后提交的新画面，或驱动不支持桌面复制，会改用 GDI 读取。此路径会在宿主中加载图形驱动，增加活动时的内存开销。只取少量截图时可以省略这一步。

`ScreenCapture::for_region(&output, region)` 只分配并读取指定矩形的像素。此底层接口的 `region.at` 始终使用全桌面坐标。若已有屏内坐标，用 `output.desktop_point([x, y])?` 转换。每次读取都会核对原显示器的身份和布局。

用 `desktop::jpeg(data, size)?` 将一帧编码为质量 85、色度采样 4:2:0 的 JPEG。下面的命令用相同的合成图比较两种编码器的耗时、输出大小和 RGB 平均绝对误差。它无需桌面，只测编码耗时，不包括屏幕采集和 IPC。

```sh
cargo test --release -p cyberhand-computer-use --test capture compare_jpeg_codecs -- --ignored --nocapture --test-threads=1
```

连续向同一个 `Computer` 请求相同显示器、相同区域的截图时，采集线程可以复用原生画面缓冲区、JPEG 编码器和编码输出缓冲区。空闲 500 毫秒后线程退出。每个进程最多有两个这样的线程，包括请求取消后仍在完成编码的线程。返回的压缩数据由 Rust 独立持有，编码器可以立即处理下一帧。

默认的 `Computer` 和自行托管的 `Server` 都在进程内采集，不会重新启动宿主程序。Windows 可能在释放 GDI 对象后仍保留部分共享桌面映射。独立 CLI 的常驻服务将大图采集放在同一二进制的短时子进程中，子进程退出时释放这些映射。

用下列命令分别测量编码器复用、原生采集和进程内截图。后两项需要交互式桌面。编码器测试对同一输入交错测量两条路径，并逐帧核对 JPEG 字节。

```sh
cargo test --release -p cyberhand-computer-use --lib measure_jpeg_reuse -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --test capture measure_capture_stages -- --ignored --nocapture --test-threads=1
cargo test --release -p cyberhand-computer-use --test capture measure_screenshots -- --ignored --nocapture --test-threads=1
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
    if !client.can_execute() {
        return Err("CyberHand service is at capacity".into());
    }
    let request = Request::new(Action::Screenshot, Options::default())?;
    let frame = client.execute(request).await?.into_result()?;
    println!("{} bytes", frame.jpeg.unwrap().len());
    Ok(())
}
```

`Client::connect` 只有在找不到端点时才返回 `Ok(None)`。身份校验失败、协议不兼容或传输中断会返回错误。取消已发出的请求会关闭这条连接，服务检测到断连后会中断后续操作并释放输入锁。已经送出的动作无法撤销。若响应丢失，应先检查桌面状态。

收到响应后先检查 `response.user_stopped()`。它为真时，`Client::can_execute()` 已转为 `false`，服务仅结束这条连接。宿主应丢弃尚未执行的动作，等用户允许后再连接。直接在进程内使用 `Computer::execute` 时也应检查此标志并停止自己的操作循环。

## 任务、光标与信任边界

使用绝对路径指定本地状态目录。目录中的 `config.json` 可配置 `cursor.name`、`cursor.detail`、`cursor.enabled` 和 `cursor.required`。颜色、任务、光标标记都在该目录下。物理输入锁由同一用户的进程共享。控制器不持有空闲任务的锁，不在空闲时捕获屏幕。

`Request::new` 在调用进程中解析会话选择。默认创建新任务，设置 `Options.resume` 可按外部 Agent 对话或工作目录恢复。显式指定 `Options.session` 的任务、指针查询和显示器枚举会跳过工作目录解析。复用控制器和复用任务相互独立。用 `Options.cursor_detail` 选择指针、名称、标题或摘要。坐标指针固定为黑色，无障碍指针按任务分色，可用 `Options.cursor_color` 指定 `#RRGGBB`。

Windows 命名管道和 Linux 抽象 Unix 套接字只服务本机同用户进程。拥有相同用户权限的其他程序也可能调用服务。只在受信任的桌面运行服务，保护好状态目录。IPC 不传递模型设置、程序路径或图片保存路径。截图以二进制 JPEG 返回，由接收方决定是否落盘。

## 许可

[MIT](LICENSE)

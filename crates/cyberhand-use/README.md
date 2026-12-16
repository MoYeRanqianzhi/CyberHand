# cyberhand-use

在 Windows 和 Linux X11 上执行单个桌面动作、获取截图、操作无障碍控件并显示带标签的光标。这个 Rust 库可直接嵌入应用，无需 CyberHand CLI 或模型服务。

```toml
[dependencies]
cyberhand-use = { path = "crates/cyberhand-use" }
tokio = { version = "1", features = ["macros", "rt"] }
```

在启用了时间和 I/O 的 Tokio 运行时中使用。下面的示例用同一个控制器截取两张图，JPEG 只在内存中传递。

```rust
use cyberhand_use::{Action, Computer, Options, Request, config};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let computer = Computer::new(config::home()?)?;
    let mut options = Options::default();
    for _ in 0..2 {
        let request = Request::new(Action::Screenshot, options)?;
        let frame = computer.execute(request).await.into_result()?;
        let id = frame.info["session"].as_str().unwrap().to_owned();
        println!("{} bytes", frame.jpeg.unwrap().len());
        options = Options { session: Some(id), ..Options::default() };
    }
    Ok(())
}
```

通过 `Action::Coordinate(desktop::Action::Click { at: [x, y], button: desktop::Button::Left })` 使用坐标动作。按原图像素给出坐标。检查 `info["status"]`，收到 `handoff` 后应停止输入。不要自动重放可能已送达的操作。

`Action::Snapshot` 和 `Action::Accessibility` 使用本机的 `agent-desktop`。Windows 需要 1.4.0 及以上版本，Linux 需要用户会话总线和 AT-SPI。操作控件时传入创建引用的任务 ID。

使用绝对路径指定本地状态目录。目录中的 `config.json` 可配置 `cursor.name`、`cursor.detail`、`cursor.enabled` 和 `cursor.required`。颜色、任务、光标标记都在该目录下。物理输入锁由同一用户的进程共享。控制器不持有空闲任务的锁，不在空闲时捕获屏幕。

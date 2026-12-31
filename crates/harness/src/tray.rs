//! Native desktop hosts deliver actions to the winit thread. They never
//! own the editable draft or change task state from a window callback.
use crate::{controls::Command, input::Task};

mod popup;
pub use popup::TrayMenu;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::Tray;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Tray;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Tray;

pub enum Event {
    Control(crate::remote::Request),
    Annotations(uuid::Uuid, anyhow::Result<crate::annotations::Menu>),
    Context(u64, anyhow::Result<crate::context::Summary>),
    Sessions(
        uuid::Uuid,
        anyhow::Result<Vec<cyberhand_computer_use::session::Summary>>,
    ),
    Compacted(u64, anyhow::Result<bool>),
    Messages(Box<crate::messages::Loaded>),
    Replayed(std::sync::Arc<std::sync::atomic::AtomicBool>, bool),
    History(
        winit::window::WindowId,
        std::time::Instant,
        String,
        bool,
        anyhow::Result<crate::picker::Recall>,
    ),
    Agent(u64, crate::runtime::Signal),
    TitleSaved(String, String),
    Transcript(u64, anyhow::Result<String>),
    Spoken(u64, anyhow::Result<()>),
    Snipped(
        winit::window::WindowId,
        anyhow::Result<std::sync::Arc<[u8]>>,
    ),
    Voice(u64, crate::voice::Signal),
    Selection(
        crate::focus::Previous,
        std::time::Instant,
        anyhow::Result<crate::clipboard::Clip>,
    ),
    Paste(
        winit::window::WindowId,
        anyhow::Result<crate::clipboard::Clip>,
    ),
    Invoke(Command),
    Shortcut(crate::wake::Chord, u32),
    #[cfg(target_os = "linux")]
    KeyboardChanged,
    #[cfg(target_os = "linux")]
    WakeLost,
    Popup(i32, i32),
    #[cfg(windows)]
    Reinstall,
}

// Both panels receive the same straight-alpha artwork. Keep the reflected
// light frozen in the tray. A moving reflection would wake the shell and
// every subscribed panel even with the entire editor asleep.
const SIDE: usize = 32;
type Pixel = [u8; 4];

pub(super) fn pixels(task: Task, waiting: bool) -> Vec<Pixel> {
    use std::sync::OnceLock;
    static ICON: OnceLock<[Pixel; SIDE * SIDE]> = OnceLock::new();
    let base = ICON.get_or_init(|| {
        std::array::from_fn(|i| lens((i % SIDE) as f32 + 0.5, (i / SIDE) as f32 + 0.5))
    });
    let mut out = base.to_vec();
    if task == Task::Idle {
        return out;
    }
    // Separate the badge from the bright rim on either panel theme.
    let badge = if waiting {
        [107., 195., 255.]
    } else if task == Task::Running {
        [28., 246., 169.]
    } else {
        [255., 181., 49.]
    };
    for y in 20..SIDE {
        for x in 20..SIDE {
            let d = (x as f32 - 25.).hypot(y as f32 - 25.);
            if d < 6. {
                let color = mix([24., 28., 78.], badge, 4.55 - d);
                out[y * SIDE + x] = rgba(color, 6. - d);
            }
        }
    }
    out
}

fn rgba([r, g, b]: [f32; 3], a: f32) -> Pixel {
    [r as u8, g as u8, b as u8, (255. * a) as u8]
}

fn mix(a: [f32; 3], b: [f32; 3], amount: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * amount.clamp(0., 1.))
}

fn lens(x: f32, y: f32) -> Pixel {
    // A continuous corner keeps more surface for the pointer than a
    // circle. All widths include a one-pixel coverage ramp at 32px.
    let dx = x - 16.;
    let dy = y - 16.;
    let d = 15.5 - (dx.powi(4) + dy.powi(4)).sqrt().sqrt();
    if d <= -0.5 {
        return [0; 4];
    }
    let glow = |z: f32| (-z * z).exp2();
    let pearl = [249., 255., 255.];
    let cyan = [54., 248., 255.];
    let rose = [255., 157., 250.];
    let arc = dy + dx * 0.58 + dx * dx * 0.028;
    let mut color = mix(
        [20., 98., 218.],
        [103., 45., 211.],
        (dx + 0.55 * dy + 10.) / 20.,
    );
    color = mix(color, cyan, 0.95 * glow((arc + 12.) / 6.3));
    color = mix(color, [80., 187., 255.], 0.84 * glow((arc - 9.) / 4.));
    color = mix(color, rose, 0.98 * glow((arc - 15.) / 4.));
    let rim = mix(cyan, rose, (dx - dy + 16.) / 32.);
    color = mix(color, [20., 27., 111.], 0.52 * glow((d - 2.9) / 1.8));
    color = mix(color, rim, 0.83 * glow((d - 1.45) / 1.1));
    color = mix(
        color,
        pearl,
        glow((d - 1.) / 0.78) * (0.38 + 0.62 * glow((dx + dy) / 11.)),
    );

    // Fold the tilted arrow about the shaft as in the glass emblem.
    // At 16px the two shoulders and the narrow dark keyline matter
    // more than an inner stroke or a separate contact point.
    let u = (0.855 * (dx - 0.7) - 0.519 * (dy + 0.3)).abs();
    let v = 0.519 * (dx - 0.7) + 0.855 * (dy + 0.3);
    let head = (0.405 * (v + 8.4) - 0.915 * u).min(1.5 + 0.27 * u - v);
    let shaft = (1.34 - u).min(8.4 - v).min(v);
    let shape = head.max(shaft).min(6.65 - u).min(v + 9.3);
    color = mix(color, [13., 30., 108.], 0.74 * (shape + 2.9).clamp(0., 1.));
    let face = mix(
        pearl,
        [114., 208., 255.],
        0.85 * glow((dy - dx * 0.42 - 1.) / 2.7),
    );
    color = mix(color, face, shape + 1.55);
    rgba(color, d + 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_keeps_clear_corners_and_badges_off_the_pointer() -> anyhow::Result<()> {
        let icons = [Task::Idle, Task::Running, Task::Stopped].map(|task| pixels(task, false));
        for icon in &icons {
            assert_eq!(icon[0][3], 0);
            assert_eq!(icon[16 * SIDE + 16], icons[0][16 * SIDE + 16]);
            assert!(icon[16 * SIDE + 16][1] > 200);
        }
        let center = 25 * SIDE + 25;
        let waiting = pixels(Task::Running, true);
        assert!(waiting[center][2] > waiting[center][1]);
        assert!(icons[1][center][1] > icons[1][center][0]);
        assert!(icons[2][center][0] > icons[2][center][1]);
        let Some(dir) = std::env::var_os("CYBERHAND_HARNESS_PREVIEW") else {
            return Ok(());
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir)?;
        let file = std::fs::File::create_new(dir.join("tray.png"))?;
        let mut png = png::Encoder::new(file, SIDE as u32, SIDE as u32 * 3);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()?
            .write_image_data(&icons.into_iter().flatten().flatten().collect::<Vec<_>>())?;
        Ok(())
    }
}

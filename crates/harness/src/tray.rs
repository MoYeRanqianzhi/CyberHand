//! Native desktop hosts deliver actions to the winit thread. They never
//! own the editable draft or change task state from a window callback.
use crate::{controls::Command, input::Task};

mod popup;
pub use popup::TrayMenu;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Tray;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Tray;

pub enum Event {
    Invoke(Command),
    Available(bool),
    Popup(i32, i32),
    #[cfg(windows)]
    Reinstall,
}

// A white arrow cut into a blue-violet lens stays legible at 16px on
// light and dark panels. The small badge indicates a running or paused
// task. Both native formats are derived from the same straight RGBA pixels.
const SIDE: usize = 32;
fn pixels(task: Task) -> Vec<[u8; 4]> {
    let mut out = Vec::with_capacity(SIDE * SIDE);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = ((x - 16.).abs() - 6.)
                .max(0.)
                .hypot(((y - 16.).abs() - 6.).max(0.));
            let alpha = ((10. - r).clamp(0., 1.) * 255.) as u8;
            let mut pixel = [(49. + 2. * x) as u8, (182. - 3.6 * y) as u8, 248, alpha];
            let (u, v) = (x - 8., y - 6.);
            if (v >= 0.
                && v * 0.22 <= u
                && v * 1.5 >= u
                && u + v <= 27.
                && (u < 6. || v < 11. || (u - v * 0.72).abs() < 2.6))
                || (v > 9. && v < 19. && (u - v * 0.72).abs() < 2.25)
            {
                pixel = [255, 255, 255, 255];
            }
            let d = (x - 26.).hypot(y - 26.);
            if task != Task::Idle && d < 6. {
                pixel = if d > 4. {
                    [29, 40, 90, 255]
                } else if task == Task::Running {
                    [70, 251, 185, 255]
                } else {
                    [255, 191, 71, 255]
                };
            }
            out.push(pixel);
        }
    }
    out
}

//! A local, non-activating result and question preview. Its only input
//! is an embedded landscape. Neither selection nor dismissal runs a tool.
use crate::{
    Preview,
    palette::Panel,
    placement::usable,
    render::{Canvas, Frame},
    tooltip::Popup,
};
use anyhow::{Context, Result};
use std::{sync::Arc, time::Instant};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
    window::{CursorIcon, Window},
};

pub const WIDTH: f32 = 456.;
pub const HEIGHT: f32 = 308.;
pub const BUTTON_Y: f32 = 261.;
pub const CENTERS: [f32; 3] = [90., 228., 366.];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Hit {
    #[default]
    None,
    Sunset,
    BlueHour,
    Other,
    Close,
    Photo,
}

fn hit([x, y]: [f32; 2]) -> Hit {
    if (x - 410.).hypot(y - 46.) <= 15. {
        return Hit::Close;
    }
    // Match the rounded image and button silhouettes in the material.
    if (x - x.clamp(34., 422.)).hypot(y - y.clamp(34., 162.)) <= 14. {
        return Hit::Photo;
    }
    for (center, choice) in CENTERS
        .into_iter()
        .zip([Hit::Sunset, Hit::BlueHour, Hit::Other])
    {
        if ((x - center).abs() - 45.).max(0.).hypot(y - BUTTON_Y) <= 18. {
            return choice;
        }
    }
    Hit::None
}

pub fn landscape() -> Result<image::RgbaImage> {
    Ok(image::load_from_memory_with_format(
        include_bytes!("../assets/afterglow.webp"),
        image::ImageFormat::WebP,
    )?
    .into_rgba8())
}

pub struct Showcase {
    pub window: Arc<Window>,
    canvas: Canvas,
    frame: Frame,
    glass: bool,
    hover: Hit,
    pressed: Hit,
    clicked: Option<Instant>,
}

impl Showcase {
    pub fn open(events: &ActiveEventLoop, parent: &mut Preview, glass: bool) -> Result<Self> {
        let monitor = parent
            .window
            .current_monitor()
            .context("missing result monitor")?;
        let [left, top, right, bottom] = usable(&monitor);
        let origin = parent.window.inner_position()?;
        let dpi = parent.frame.scale;
        let scale = dpi
            .min((right - left) as f32 / WIDTH)
            .min((bottom - top) as f32 / HEIGHT);
        let contents = parent.line.show_text(scale);
        let size = PhysicalSize::new(contents.width, contents.height);
        let x = origin.x + (parent.window.inner_size().width as i32 - size.width as i32) / 2;
        let above = origin.y + (23. * dpi).round() as i32 - size.height as i32;
        let below = origin.y + (117. * dpi).round() as i32;
        let y = if above >= top || below + size.height as i32 > bottom {
            above
        } else {
            below
        };
        let at = PhysicalPosition::new(
            x.clamp(left, (right - size.width as i32).max(left)),
            y.clamp(top, (bottom - size.height as i32).max(top)),
        );
        let window = Popup::window(events, at, size, false, false)?;
        window.set_title("CyberHand show");
        let mut frame = Frame {
            scale,
            info: contents.info,
            exhibit: [Hit::Sunset as u8 as f32, 0., 0., 0.],
            ..Frame::default()
        };
        let mut canvas = parent.canvas.detail(
            window.clone(),
            &contents.mask,
            Some(&landscape()?),
            &mut frame,
        )?;
        canvas.draw(&frame)?;
        window.set_visible(true);
        window.request_redraw();
        Ok(Self {
            window,
            canvas,
            frame,
            glass,
            hover: Hit::None,
            pressed: Hit::None,
            clicked: None,
        })
    }

    // The editor already has an animation clock. Do not wake the second
    // surface while the image is still or while its pointer is disabled.
    pub fn animate(&mut self, now: Instant, seconds: f32) {
        if self.frame.gesture[3] != 0. || self.clicked.is_some() {
            self.frame.seconds = seconds;
            if let Some(start) = self.clicked {
                let remaining = 1. - now.saturating_duration_since(start).as_secs_f32() / 0.55;
                self.frame.gesture[2] = remaining.max(0.);
                if remaining <= 0. {
                    self.clicked = None;
                }
            }
            self.window.request_redraw();
        }
    }

    fn point(&mut self, point: [f32; 2]) {
        let hover = hit(point);
        if hover != self.hover {
            self.hover = hover;
            let glass = self.glass && hover == Hit::Photo;
            self.window.set_cursor_visible(!glass);
            self.window
                .set_cursor(if matches!(hover, Hit::None | Hit::Photo) {
                    CursorIcon::Default
                } else {
                    CursorIcon::Pointer
                });
            self.frame.gesture[3] = f32::from(glass);
            self.frame.exhibit[1] = hover as u8 as f32;
            self.window.request_redraw();
        }
        if self.frame.gesture[3] != 0. {
            self.frame.exhibit[2..].copy_from_slice(&point);
            self.window.request_redraw();
        }
    }

    // Return only a completed choice. A press followed by a drag outside
    // the original target cannot dismiss the window or select an answer.
    fn event(&mut self, event: WindowEvent) -> Result<Hit> {
        match event {
            WindowEvent::RedrawRequested => self.canvas.draw(&self.frame)?,
            WindowEvent::CloseRequested => return Ok(Hit::Close),
            WindowEvent::CursorMoved { position, .. } => {
                self.point([
                    position.x as f32 / self.frame.scale,
                    position.y as f32 / self.frame.scale,
                ]);
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => self.leave(),
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => {
                if state.is_pressed() {
                    self.pressed = self.hover;
                    if self.glass && self.hover == Hit::Photo {
                        // A ripple stays at the press, even when the
                        // pointer immediately moves to another target.
                        self.clicked = Some(Instant::now());
                        self.frame.gesture[..2].copy_from_slice(&self.frame.exhibit[2..]);
                        self.frame.gesture[2] = 1.;
                        self.window.request_redraw();
                    }
                } else if std::mem::take(&mut self.pressed) == self.hover {
                    if matches!(self.hover, Hit::Close | Hit::Other) {
                        return Ok(self.hover);
                    }
                    if matches!(self.hover, Hit::Sunset | Hit::BlueHour) {
                        self.frame.exhibit[0] = self.hover as u8 as f32;
                        self.window.request_redraw();
                    }
                }
            }
            _ => {}
        }
        Ok(Hit::None)
    }

    pub fn leave(&mut self) {
        self.pressed = Hit::None;
        self.point([0.; 2]);
    }
}

impl Drop for Showcase {
    fn drop(&mut self) {
        // Winit may retain the cursor visibility flag until the window's
        // final native handle is dropped. Restore it before unmapping.
        self.window.set_cursor_visible(true);
    }
}

impl Preview {
    pub fn show_event(&mut self, event: WindowEvent) -> Result<()> {
        let answer = self.showcase.as_mut().unwrap().event(event)?;
        if answer == Hit::Close || answer == Hit::Other {
            self.showcase = None;
            self.window.focus_window();
            if answer == Hit::Other {
                self.panel = Panel::notice(if self.line.chinese {
                    "在下方输入你的想法"
                } else {
                    "Type your own suggestion below"
                });
                self.refresh = false;
                self.window.request_redraw();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_and_choices_have_separate_hit_regions() -> Result<()> {
        assert_eq!(landscape()?.dimensions(), (1200, 450));
        assert!(hit([410., 46.]) == Hit::Close);
        assert!(hit([20., 20.]) == Hit::None);
        assert!(hit([228., 98.]) == Hit::Photo);
        assert!(hit([159., BUTTON_Y]) == Hit::None);
        assert!(hit([366., BUTTON_Y]) == Hit::Other);
        Ok(())
    }
}

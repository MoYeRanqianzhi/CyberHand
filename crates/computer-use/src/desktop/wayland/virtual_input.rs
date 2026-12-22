//! Wayland virtual devices live on this connection. They send events to
//! the existing seat and do not grab the user's devices or change the
//! keymap of a physical keyboard.
use super::{Client, Events, Output, Point};
use crate::desktop::linux;
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{MemfdFlags, memfd_create},
    time::{ClockId, clock_gettime},
};
use std::{fmt::Write as _, fs::File, io::Write as _, os::fd::AsFd};
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_pointer,
        wl_seat::{Capability, WlSeat},
    },
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1 as Keyboards,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1 as Keyboard,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 as Pointers,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1 as Pointer,
};

delegate_noop!(Events: ignore Keyboards);
delegate_noop!(Events: ignore Keyboard);
delegate_noop!(Events: ignore Pointers);
delegate_noop!(Events: ignore Pointer);

fn now() -> u32 {
    let ts = clock_gettime(ClockId::Monotonic);
    (ts.tv_sec * 1000 + ts.tv_nsec / 1_000_000) as u32
}

// The virtual pointer addresses the whole compositor layout. Even a
// correctly selected image cannot disambiguate a logical point shared by
// two outputs. Test the actual 24.8 coordinates sent to the compositor,
// preserving fractions on scaled outputs and signed desktop origins.
pub(super) fn logical_position(outputs: &[Output], index: usize, local: Point) -> Result<[i64; 2]> {
    let o = &outputs[index];
    let mut position = [0; 2];
    for axis in 0..2 {
        let scaled = i64::from(local[axis]) * i64::from(o.logical_size()[axis]);
        let offset = scaled.checked_mul(256).context("invalid Wayland extent")?
            / i64::from(o.pixels()[axis]);
        position[axis] = i64::from(o.origin[axis]) * 256 + offset;
    }
    for (i, other) in outputs.iter().enumerate() {
        if i != index {
            let overlaps = (0..2).all(|axis| {
                let delta = position[axis] - i64::from(other.origin[axis]) * 256;
                (0..i64::from(other.logical_size()[axis]) * 256).contains(&delta)
            });
            ensure!(
                !overlaps,
                "Wayland pointer target overlaps multiple logical outputs"
            );
        }
    }
    Ok(position)
}

// Translate the shared XKB names to Linux input codes. Chords describe
// actual keys on the virtual US layout. Text has its own Unicode keymap.
const ROWS: &[(u8, &str)] = &[
    (2, "1234567890-="),
    (16, "qwertyuiop[]"),
    (30, "asdfghjkl;'`"),
    (43, "\\zxcvbnm,./"),
];
const SPECIAL: &[(u8, u32)] = &[
    (1, 0xff1b),
    (14, 0xff08),
    (15, 0xff09),
    (28, 0xff0d),
    (29, 0xffe3),
    (42, 0xffe1),
    (56, 0xffe9),
    (57, 32),
    (102, 0xff50),
    (103, 0xff52),
    (104, 0xff55),
    (105, 0xff51),
    (106, 0xff53),
    (107, 0xff57),
    (108, 0xff54),
    (109, 0xff56),
    (110, 0xff63),
    (111, 0xffff),
    (125, 0xffeb),
];

pub(super) fn code(name: &str) -> Result<u8> {
    let symbol = linux::named_keysym(name)?;
    match symbol {
        0xffbe..=0xffc7 => Ok(59 + (symbol - 0xffbe) as u8),
        0xffc8..=0xffc9 => Ok(87 + (symbol - 0xffc8) as u8),
        _ => SPECIAL
            .iter()
            .find(|(_, s)| *s == symbol)
            .map(|&(c, _)| c)
            .or_else(|| {
                ROWS.iter().find_map(|&(c, row)| {
                    row.bytes()
                        .position(|b| u32::from(b) == symbol)
                        .map(|i| c + i as u8)
                })
            })
            .context("unknown Wayland key or missing shift modifier"),
    }
}

pub(super) fn supported(client: &Client) -> bool {
    client.global::<Pointers>().is_some() && client.global::<Keyboards>().is_some()
}

pub(super) struct Devices {
    seat: WlSeat,
    pointer: Option<Pointer>,
    keyboards: Keyboards,
    keyboard: Option<Keyboard>,
    modifiers: u32,
}

impl Devices {
    pub fn new(client: &Client) -> Result<Self> {
        let seats = client
            .events
            .globals
            .iter()
            .filter(|(_, name, _)| name == "wl_seat")
            .count();
        ensure!(
            seats == 1,
            "virtual input requires an unambiguous Wayland seat"
        );
        let seat = client
            .bind::<WlSeat>(7)
            .context("Wayland seat unavailable")?;
        Ok(Self {
            seat,
            pointer: None,
            keyboards: client
                .bind::<Keyboards>(1)
                .context("no Wayland virtual keyboard")?,
            keyboard: None,
            modifiers: 0,
        })
    }

    // On an empty seat the first virtual device adds a capability.
    // Already running applications must create their wl_pointer or
    // wl_keyboard in response before they can receive the first event.
    pub fn prepare(&mut self, c: &mut Client, pointer: bool, keyboard: bool) -> Result<bool> {
        let new_pointer = pointer && c.events.seat_caps & Capability::Pointer.bits() == 0;
        let new_keyboard = keyboard && c.events.seat_caps & Capability::Keyboard.bits() == 0;
        if new_pointer {
            self.pointer(c)?;
        }
        if new_keyboard {
            self.keyboard(c)?;
            c.sync()?;
        }
        Ok(new_pointer || new_keyboard)
    }

    pub fn pointer(&mut self, c: &mut Client) -> Result<&Pointer> {
        if self.pointer.is_none() {
            let manager = c
                .bind::<Pointers>(2)
                .context("no Wayland virtual pointer")?;
            self.pointer =
                Some(manager.create_virtual_pointer(Some(&self.seat), &c.queue.handle(), ()));
            manager.destroy();
            c.sync()?;
            if c.global::<super::CopyManager>().is_some()
                && c.global::<super::Sources>().is_some()
                && c.events.seat_caps & Capability::Pointer.bits() != 0
            {
                c.watch_pointer()?;
            }
        }
        Ok(self.pointer.as_ref().unwrap())
    }

    pub fn motion(&mut self, c: &mut Client, index: usize, local: Point) -> Result<()> {
        let logical = logical_position(&c.events.outputs, index, local)?;
        let mut pos = [0; 2];
        let mut extent = [0; 2];
        for axis in 0..2 {
            let min = c
                .events
                .outputs
                .iter()
                .map(|o| i64::from(o.origin[axis]))
                .min()
                .unwrap();
            let max = c
                .events
                .outputs
                .iter()
                .map(|o| i64::from(o.origin[axis]) + i64::from(o.logical_size()[axis]))
                .max()
                .unwrap();
            pos[axis] = (logical[axis] - min * 256).try_into()?;
            extent[axis] = ((max - min) * 256).try_into()?;
        }
        let pointer = self.pointer(c)?;
        pointer.motion_absolute(now(), pos[0], pos[1], extent[0], extent[1]);
        pointer.frame();
        c.sync()
    }

    pub fn button(&mut self, c: &mut Client, code: u32, down: bool) -> Result<()> {
        let p = self.pointer(c)?;
        p.button(
            now(),
            code,
            if down {
                wl_pointer::ButtonState::Pressed
            } else {
                wl_pointer::ButtonState::Released
            },
        );
        p.frame();
        c.sync()
    }

    pub fn wheel(&mut self, c: &mut Client, horizontal: bool, delta: i32) -> Result<()> {
        let p = self.pointer(c)?;
        let axis = if horizontal {
            wl_pointer::Axis::HorizontalScroll
        } else {
            wl_pointer::Axis::VerticalScroll
        };
        p.axis_source(wl_pointer::AxisSource::Wheel);
        p.axis_discrete(now(), axis, 10.0 * f64::from(delta), delta);
        p.frame();
        c.sync()
    }

    fn bind_keyboard(&self, c: &Client, map: &str) -> Result<Keyboard> {
        let mut fd = File::from(memfd_create(c"cyberhand-keymap", MemfdFlags::CLOEXEC)?);
        fd.write_all(map.as_bytes())?;
        fd.write_all(&[0])?;
        let keyboard = self
            .keyboards
            .create_virtual_keyboard(&self.seat, &c.queue.handle(), ());
        keyboard.keymap(1, fd.as_fd(), (map.len() + 1).try_into()?);
        Ok(keyboard)
    }

    fn keyboard(&mut self, c: &Client) -> Result<&Keyboard> {
        if self.keyboard.is_none() {
            self.keyboard = Some(self.bind_keyboard(
                c,
                r#"xkb_keymap {
                xkb_keycodes { include "evdev+aliases(qwerty)" };
                xkb_types { include "complete" };
                xkb_compatibility { include "complete" };
                xkb_symbols { include "pc+us" };
            };"#,
            )?);
        }
        Ok(self.keyboard.as_ref().unwrap())
    }

    pub fn key(&mut self, c: &mut Client, code: u8, down: bool) -> Result<()> {
        let keyboard = self.keyboard(c)?.clone();
        keyboard.key(now(), code.into(), down.into());
        let mask = match code {
            42 => 1,
            29 => 4,
            56 => 8,
            125 => 64,
            _ => 0,
        };
        if mask != 0 {
            if down {
                self.modifiers |= mask;
            } else {
                self.modifiers &= !mask;
            }
            keyboard.modifiers(self.modifiers, 0, 0, 0);
        }
        c.sync()
    }

    // Only hexadecimal keysyms, never unescaped user strings, enter the
    // keymap. The temporary device disappears even if the text is cancelled.
    pub fn text_keyboard(&self, c: &Client, symbols: &[u32]) -> Result<TextKeyboard> {
        let mut map = String::from("xkb_keymap { xkb_keycodes { minimum=8; maximum=255;");
        for i in 0..symbols.len() {
            write!(map, "<K{i}>={};", i + 9)?;
        }
        map.push_str(
            r#"}; xkb_types { type "ONE_LEVEL" { modifiers=None; map[None]=Level1; }; };
            xkb_compatibility {}; xkb_symbols {"#,
        );
        for (i, sym) in symbols.iter().enumerate() {
            write!(map, "key <K{i}> {{ type=\"ONE_LEVEL\", [0x{sym:x}] }};")?;
        }
        map.push_str("}; };");
        Ok(TextKeyboard(
            self.bind_keyboard(c, &map)?,
            c.connection.clone(),
        ))
    }
}

// The text future can be dropped at any character boundary while its
// parent desktop remains usable. Retire the temporary keymap then too.
pub(super) struct TextKeyboard(Keyboard, wayland_client::Connection);

impl TextKeyboard {
    pub fn type_symbol(&self, c: &mut Client, index: usize) -> Result<()> {
        let code = index as u32 + 1;
        self.0.key(now(), code, 1);
        self.0.key(now(), code, 0);
        c.sync()
    }
}
impl Drop for TextKeyboard {
    fn drop(&mut self) {
        self.0.destroy();
        let _ = self.1.flush();
    }
}

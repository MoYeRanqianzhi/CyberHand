//! The status item and the keyboard reservations live on the same AppKit
//! thread as winit. Callbacks only post messages into the existing UI loop.
use super::{Event, pixels};
use crate::{
    controls::{Command, Menu},
    wake::Chord,
};
use anyhow::{Context, Result, bail};
use std::{ffi::c_void, ptr::NonNull};
use winit::event_loop::EventLoopProxy;

unsafe extern "C" {
    fn ch_tray_start(
        ctx: *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, u32),
    ) -> *mut c_void;
    fn ch_tray_bind(tray: *mut c_void, keys: *const u32, count: usize) -> i32;
    fn ch_tray_image(tray: *mut c_void, pixels: *const [u8; 4], title: *const u8, len: usize);
    fn ch_tray_close(tray: *mut c_void);
}

extern "C" fn deliver(ctx: *mut c_void, id: u32, time: u32) {
    // SAFETY: Tray keeps the boxed proxy alive until all menu targets and
    // registered event handlers have been removed on this same thread.
    let proxy = unsafe { &*ctx.cast::<EventLoopProxy<Event>>() };
    let event = match id {
        0 => Event::Invoke(Command::Show),
        1 => {
            let point = crate::placement::pointer().unwrap_or_default();
            Event::Popup(point[0], point[1])
        }
        _ => Event::Shortcut(
            Chord {
                key: id as u8,
                modifiers: (id >> 8) as u8,
            },
            time,
        ),
    };
    let _ = proxy.send_event(event);
}

pub struct Tray {
    handle: NonNull<c_void>,
    _proxy: Box<EventLoopProxy<Event>>,
}
impl Tray {
    pub fn start(proxy: EventLoopProxy<Event>) -> Result<Option<Self>> {
        let mut proxy = Box::new(proxy);
        // SAFETY: the allocation is stable across moves of Tray.
        let handle = NonNull::new(unsafe { ch_tray_start((&raw mut *proxy).cast(), deliver) })
            .context("cannot initialize macOS menu bar shortcuts")?;
        Ok(Some(Self {
            handle,
            _proxy: proxy,
        }))
    }
    pub fn bind(&mut self, keys: &[Chord]) -> Result<()> {
        let mut bindings = Vec::with_capacity(keys.len());
        for chord in keys {
            let code = match chord.key {
                b' ' => 49,
                0x70..=0x83 => [
                    122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64,
                    79, 80, 90,
                ][usize::from(chord.key - 0x70)],
                k if k.is_ascii_alphanumeric() => cyberhand_computer_use::desktop::macos_key_code(
                    &char::from(k.to_ascii_lowercase()).to_string(),
                )?,
                _ => bail!("macOS has no hardware code for {chord}"),
            };
            // Encode the logical identity separately from the physical key
            // so a queued notification survives a contextual binding update.
            bindings.push(
                u32::from(code) << 16 | u32::from(chord.modifiers) << 8 | u32::from(chord.key),
            );
        }
        // SAFETY: registration consumes a bounded immutable slice synchronously.
        let index =
            unsafe { ch_tray_bind(self.handle.as_ptr(), bindings.as_ptr(), bindings.len()) };
        if index > 0 {
            bail!(
                "{} is unavailable or already registered",
                keys[index as usize - 1]
            );
        }
        Ok(())
    }
    pub fn update(&mut self, menu: &Menu) {
        let rgba = pixels(menu.task, menu.waiting);
        // SAFETY: the bridge copies the shared 32x32 artwork and tooltip.
        unsafe {
            ch_tray_image(
                self.handle.as_ptr(),
                rgba.as_ptr(),
                menu.title.as_ptr(),
                menu.title.len(),
            )
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: unregister before dropping the callback context.
        unsafe { ch_tray_close(self.handle.as_ptr()) }
    }
}

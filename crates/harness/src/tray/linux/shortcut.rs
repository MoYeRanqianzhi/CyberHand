//! A passive X11 grab is independent of StatusNotifierItem, the session
//! bus and the lifetime of the input window. Block on the display socket
//! until a registered key, a configuration change or shutdown arrives.
use super::{Event, EventLoopProxy, PollFd, PollFlags, UnixStream, poll, thread};
use crate::wake::{ALT, CTRL, Chord, SHIFT, SUPER};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::mpsc,
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event as XEvent, xkb,
        xproto::{ConnectionExt, GrabMode, Mapping},
    },
    rust_connection::RustConnection,
};

type Request = (Vec<Chord>, mpsc::SyncSender<Result<()>>);

pub(super) struct Listener {
    signal: UnixStream,
    change: mpsc::Sender<Request>,
}

impl Listener {
    pub fn new(proxy: EventLoopProxy<Event>) -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        // Without detectable repeat a held shortcut can look like a
        // stream of release/press pairs, completing a double tap.
        ensure!(xkb::use_extension(&conn, 1, 0)?.reply()?.supported);
        let bit = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let flags = xkb::per_client_flags(
            &conn,
            xkb::ID::USE_CORE_KBD.into(),
            bit,
            bit,
            0u32.into(),
            0u32.into(),
            0u32.into(),
        )?
        .reply()?;
        ensure!(flags.value.contains(bit), "X11 lacks detectable repeat");
        // Switching the active group does not replace any keymap rows.
        // Subscribe before resolving the initial binding to avoid missing
        // either a group switch or a hardware keyboard replacement.
        let parts = xkb::MapPart::KEY_SYMS | xkb::MapPart::MODIFIER_MAP;
        xkb::select_events(
            &conn,
            xkb::ID::USE_CORE_KBD.into(),
            Default::default(),
            xkb::EventType::MAP_NOTIFY | xkb::EventType::NEW_KEYBOARD_NOTIFY,
            parts,
            parts,
            &xkb::SelectEventsAux::default().state_notify(xkb::SelectEventsAuxStateNotify {
                affect_state: xkb::StatePart::GROUP_STATE,
                state_details: xkb::StatePart::GROUP_STATE,
            }),
        )?
        .check()?;
        let (signal, read) = UnixStream::pair()?;
        let (change, requests) = mpsc::channel();
        thread::Builder::new().name("wake".into()).spawn(move || {
            if let Err(error) = listen(conn, root, read, requests, &proxy) {
                eprintln!("Wake shortcut unavailable: {error}");
                let _ = proxy.send_event(Event::WakeLost);
            }
        })?;
        Ok(Self { signal, change })
    }

    pub fn bind(&mut self, keys: &[Chord]) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.change.send((keys.to_vec(), tx))?;
        self.signal.write_all(&[1])?;
        rx.recv()?
    }
}

type Grabs = BTreeMap<(u8, u16), Chord>;

fn resolve(conn: &RustConnection, keys: &[Chord]) -> Result<Grabs> {
    let mut grabs = Grabs::new();
    if keys.is_empty() {
        return Ok(grabs);
    }
    let setup = conn.setup();
    let first = setup.min_keycode;
    let map = conn.get_keyboard_mapping(first, setup.max_keycode - first + 1)?;
    let mods = conn.get_modifier_mapping()?;
    let group = xkb::get_state(conn, xkb::ID::USE_CORE_KBD.into())?
        .reply()?
        .group
        .into();
    let map = map.reply()?;
    let mods = mods.reply()?;
    let width = usize::from(map.keysyms_per_keycode);
    let per_mod = usize::from(mods.keycodes_per_modifier());
    ensure!(width > 0 && per_mod > 0, "empty keyboard map");
    let mut masks = [0u16; 4];
    let mut locks = 0u16;
    for (index, &code) in mods.keycodes.iter().enumerate() {
        if code < first {
            continue;
        }
        let mask = 1 << (index / per_mod);
        let start = usize::from(code - first) * width;
        for &symbol in &map.keysyms[start..start + width] {
            match symbol {
                0xffe9 | 0xffea => masks[0] |= mask, // Alt
                0xffe3 | 0xffe4 => masks[1] |= mask, // Control
                0xffe1 | 0xffe2 => masks[2] |= mask, // Shift
                0xffeb | 0xffec => masks[3] |= mask, // Super
                0xffe5 | 0xffe6 | 0xff7f | 0xff14 => locks |= mask,
                _ => {}
            }
        }
    }
    // Resolve the same letters as physical input. A German Z is at the
    // US Y key even when both groups share one server-side keymap.
    let mut plain = [0; 256];
    if group == 0 {
        for (slot, row) in plain[usize::from(first)..]
            .iter_mut()
            .zip(map.keysyms.chunks_exact(width))
        {
            *slot = row[0];
        }
    } else {
        for (code, levels) in cyberhand_computer_use::desktop::x11_key_symbols(conn, group)? {
            plain[usize::from(code)] = levels[0];
        }
    }
    for &chord in keys {
        let symbol = match chord.key {
            n if n >= 0x70 => 0xffbe + u32::from(n - 0x70),
            n => u32::from(n.to_ascii_lowercase()),
        };
        let code = plain
            .iter()
            .rposition(|&s| s == symbol)
            .context("wake key unavailable in this layout")? as u8;
        let mut required = 0;
        for (bit, mask) in [ALT, CTRL, SHIFT, SUPER].into_iter().zip(masks) {
            if chord.modifiers & bit != 0 {
                ensure!(mask.is_power_of_two(), "missing or ambiguous modifier");
                required |= mask;
            }
        }
        // Ignore lock state, but never match extra Shift/Alt/Ctrl keys.
        let mut subset = locks;
        loop {
            grabs.insert((code, required | subset), chord);
            if subset == 0 {
                break;
            }
            subset = (subset - 1) & locks;
        }
    }
    Ok(grabs)
}

fn replace(conn: &RustConnection, root: u32, active: &mut Grabs, keys: &[Chord]) -> Result<()> {
    let next = resolve(conn, keys)?;
    let mut added = Vec::new();
    for &(code, mask) in next.keys().filter(|key| !active.contains_key(key)) {
        let result = conn
            .grab_key(
                false,
                root,
                mask.into(),
                code,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )?
            .check();
        if let Err(error) = result {
            // Even a conflict in just one lock state invalidates the
            // entire candidate. Keep every previous registration intact.
            for (key, mods) in added {
                conn.ungrab_key(key, root, mods)?.check()?;
            }
            return Err(error.into());
        }
        added.push((code, mask.into()));
    }
    for &(code, mask) in active.keys().filter(|key| !next.contains_key(key)) {
        conn.ungrab_key(code, root, mask.into())?.check()?;
    }
    *active = next;
    Ok(())
}

fn listen(
    conn: RustConnection,
    root: u32,
    mut read: UnixStream,
    requests: mpsc::Receiver<Request>,
    proxy: &EventLoopProxy<Event>,
) -> Result<()> {
    let mut active = Grabs::new();
    let mut held = None;
    let mut changing = false;
    loop {
        // Synchronous registration replies can also pull queued input
        // into x11rb. Always drain that queue before waiting on the fd.
        while let Some(event) = conn.poll_for_event()? {
            match event {
                XEvent::XkbMapNotify(_)
                | XEvent::XkbNewKeyboardNotify(_)
                | XEvent::XkbStateNotify(_)
                | XEvent::MappingNotify(x11rb::protocol::xproto::MappingNotifyEvent {
                    request: Mapping::KEYBOARD | Mapping::MODIFIER,
                    ..
                }) => {
                    // Coalesce a burst of map updates. Old grabs can still
                    // deliver buffered events until the UI rebinds them.
                    if !changing {
                        changing = true;
                        if proxy.send_event(Event::KeyboardChanged).is_err() {
                            return Ok(());
                        }
                    }
                }
                XEvent::KeyPress(e) if held.is_none() => {
                    let key = (e.detail, u16::from(e.state) & 0xff);
                    let Some(&chord) = active.get(&key) else {
                        continue;
                    };
                    // XKB can announce a new keyboard immediately before
                    // its first key press. The old grab may still be valid.
                    // In that small window only, confirm the physical key
                    // and modifier mask still resolve to the same shortcut.
                    if changing
                        && !resolve(&conn, &[chord]).is_ok_and(|current| current.contains_key(&key))
                    {
                        continue;
                    }
                    held = Some(e.detail);
                    if proxy.send_event(Event::Shortcut(chord, e.time)).is_err() {
                        return Ok(());
                    }
                }
                XEvent::KeyRelease(e) if held == Some(e.detail) => held = None,
                _ => {}
            }
        }
        let mut fds = [
            PollFd::new(&read, PollFlags::IN),
            PollFd::new(conn.stream(), PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Err(rustix::io::Errno::INTR) => continue,
            result => {
                result?;
            }
        }
        if !fds[0].revents().is_empty() {
            if read.read(&mut [0])? == 0 {
                return Ok(());
            }
            let (keys, tx) = requests.recv()?;
            let _ = tx.send(replace(&conn, root, &mut active, &keys));
            changing = false;
        }
    }
}

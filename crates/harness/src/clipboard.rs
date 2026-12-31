//! Explicit paste and file selection. Owners can be other processes, so
//! conversions run off the window thread. Never synthesize Copy or use
//! the clipboard as a transport for keyboard input.
#[cfg(target_os = "linux")]
use anyhow::{Context, bail};
use anyhow::{Result, ensure};
use std::{path::PathBuf, sync::Arc};

pub enum Clip {
    Text(String),
    Files(Vec<PathBuf>),
    Image(Arc<[u8]>),
}

// Native windows can stay mapped across A -> B -> A, and result workers
// need not finish in submission order. Only the owner may release the
// current editor's deferred Send, even for two reads at the same caret.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Ticket(usize);

impl Ticket {
    pub fn take<T>(self, slot: &mut Option<Pending<T>>) -> Option<Pending<T>> {
        slot.take_if(|job| job.ticket == self)
    }
}

pub(super) enum PasteInto {
    Editor(Ticket, std::time::Instant),
    Provider(std::time::Instant),
    Answer,
}

/// Clipboard, desktop selection and history reads can all finish late.
/// Keep one explicit send intent with the destination that started the
/// read. Repeated Enter, mouse and hotkey events coalesce. Changing the
/// input invalidates the insertion, while changing the recipient only
/// cancels automatic delivery and leaves the pasted draft for inspection.
pub(super) struct Pending<T> {
    pub ticket: Ticket,
    destination: T,
    send: bool,
    edited: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AfterPaste {
    Discard,
    Insert,
    Submit,
    DestinationChanged,
}

impl<T: PartialEq> Pending<T> {
    pub fn new(destination: T) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            ticket: Ticket(NEXT.fetch_add(1, Ordering::Relaxed)),
            destination,
            send: false,
            edited: false,
        }
    }

    pub fn defer(&mut self) {
        self.send = true;
    }

    pub fn edited(&mut self) {
        self.edited = true;
    }

    pub fn finish(self, current: T) -> AfterPaste {
        if self.edited {
            AfterPaste::Discard
        } else if !self.send {
            AfterPaste::Insert
        } else if current != self.destination {
            AfterPaste::DestinationChanged
        } else {
            AfterPaste::Submit
        }
    }
}

const MAX: usize = 32 << 20;

#[cfg(target_os = "linux")]
mod wayland;

// The compositor associates offers with the GUI client's keyboard
// focus. Keep that connection across editor and result windows.
#[derive(Clone, Default)]
pub struct Clipboard {
    #[cfg(target_os = "linux")]
    native: Option<Arc<wayland::Clipboard>>,
}

impl Clipboard {
    #[cfg(target_os = "linux")]
    pub fn connect(&mut self, handle: winit::event_loop::OwnedDisplayHandle) -> Result<()> {
        self.native = Some(Arc::new(wayland::Clipboard::open(handle)?));
        Ok(())
    }

    pub fn read(&self, text_only: bool) -> Result<Clip> {
        #[cfg(target_os = "linux")]
        if crate::wayland() {
            return self
                .native
                .as_ref()
                .context("Wayland clipboard unavailable")?
                .read(text_only);
        }
        read(text_only)
    }

    pub fn copy(&self, window: &winit::window::Window, text: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if crate::wayland() {
            return self
                .native
                .as_ref()
                .context("Wayland clipboard unavailable")?
                .copy(text);
        }
        copy(window, text)
    }
}

fn png(bytes: Vec<u8>) -> Result<Clip> {
    ensure!(
        bytes.len() <= MAX && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "invalid clipboard image"
    );
    let decoder =
        image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Png);
    let (w, h) = decoder.into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && w <= 8192 && h <= 8192 && u64::from(w) * u64::from(h) <= 20_000_000,
        "clipboard image too large"
    );
    Ok(Clip::Image(bytes.into()))
}

#[cfg(windows)]
fn read(text_only: bool) -> Result<Clip> {
    use std::{os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::{
        System::{
            DataExchange::*,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
        },
        UI::Shell::DragQueryFileW,
    };
    struct Owner;
    impl Drop for Owner {
        fn drop(&mut self) {
            // SAFETY: The guard is created only after this worker opened
            // the clipboard and is dropped on the same thread.
            unsafe {
                CloseClipboard();
            }
        }
    }
    fn bytes(format: u32) -> Result<Vec<u8>> {
        // SAFETY: Clipboard ownership remains with the system. GlobalLock
        // lends exactly GlobalSize bytes until the matching unlock.
        unsafe {
            let handle = GetClipboardData(format);
            ensure!(!handle.is_null(), "clipboard format unavailable");
            let len = GlobalSize(handle);
            ensure!(len > 0 && len <= 96 << 20, "clipboard data too large");
            let data = GlobalLock(handle);
            ensure!(!data.is_null(), "cannot read clipboard");
            let copy = std::slice::from_raw_parts(data.cast::<u8>(), len).to_vec();
            GlobalUnlock(handle);
            Ok(copy)
        }
    }
    // SAFETY: No clipboard memory is retained after the guard drops.
    // CF_HDROP is accessed through the system path enumerator.
    unsafe {
        ensure!(OpenClipboard(null_mut()) != 0, "clipboard busy");
        let owner = Owner;
        if !text_only && IsClipboardFormatAvailable(CF_HDROP.into()) != 0 {
            let handle = GetClipboardData(CF_HDROP.into());
            ensure!(!handle.is_null(), "clipboard files unavailable");
            let count = DragQueryFileW(handle, u32::MAX, null_mut(), 0);
            ensure!((1..=64).contains(&count), "invalid file count");
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(handle, i, null_mut(), 0);
                ensure!((1..=32767).contains(&len), "invalid clipboard path");
                let mut data = vec![0; len as usize + 1];
                ensure!(
                    DragQueryFileW(handle, i, data.as_mut_ptr(), len + 1) == len,
                    "clipboard path changed"
                );
                let path = PathBuf::from(std::ffi::OsString::from_wide(&data[..len as usize]));
                ensure!(path.is_absolute(), "expected an absolute file path");
                paths.push(path);
            }
            return Ok(Clip::Files(paths));
        }
        if !text_only {
            let native = RegisterClipboardFormatW(windows_sys::core::w!("PNG"));
            if native != 0 && IsClipboardFormatAvailable(native) != 0 {
                return png(bytes(native)?);
            }
            for format in [CF_DIBV5, CF_DIB] {
                if IsClipboardFormatAvailable(format.into()) != 0 {
                    let dib = bytes(format.into())?;
                    drop(owner);
                    return bitmap(&dib);
                }
            }
        }
        let bytes = bytes(CF_UNICODETEXT.into())?;
        ensure!(bytes.len() <= 65536, "pasted text too long");
        let words = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .take_while(|v| *v != 0)
            .collect::<Vec<_>>();
        Ok(Clip::Text(String::from_utf16(&words)?))
    }
}

#[cfg(windows)]
fn bitmap(data: &[u8]) -> Result<Clip> {
    // CF_DIB has no BMP file header. Restrict input to standard RGB and
    // bitfield desktop surfaces; compressed formats need a different path.
    use image::{ImageFormat, ImageReader, Limits};
    use std::io::Cursor;
    ensure!(data.len() >= 40, "short clipboard bitmap");
    let header = u32::from_le_bytes(data[..4].try_into()?) as usize;
    let bits = u16::from_le_bytes(data[14..16].try_into()?);
    let mode = u32::from_le_bytes(data[16..20].try_into()?);
    ensure!(
        matches!(header, 40 | 52 | 56 | 108 | 124)
            && matches!(bits, 24 | 32)
            && matches!(mode, 0 | 3),
        "unsupported clipboard bitmap"
    );
    let start = header + if mode == 3 && header == 40 { 12 } else { 0 };
    ensure!(data.len() > start, "truncated clipboard bitmap");
    let mut bytes = Vec::with_capacity(data.len() + 14);
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&((data.len() + 14) as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&((start + 14) as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Bmp);
    let mut limits = Limits::default();
    limits.max_alloc = Some(96 << 20);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let mut output = Cursor::new(Vec::new());
    reader.decode()?.write_to(&mut output, ImageFormat::Png)?;
    png(output.into_inner())
}

#[cfg(target_os = "linux")]
pub fn local_files(text: &str) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for uri in text
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        // URL normalization treats "file:relative" as an absolute path.
        // A selection must already be absolute before decoding or it
        // could attach a different file at the root of this computer.
        ensure!(
            uri.get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("file:/")),
            "expected an absolute file URI"
        );
        let url = reqwest::Url::parse(uri)?;
        ensure!(
            url.scheme() == "file"
                && url.host_str().is_none_or(|s| s == "localhost")
                && url.query().is_none()
                && url.fragment().is_none(),
            "expected a local file URI"
        );
        let path = url
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("cannot decode file URI"))?;
        ensure!(
            !path.as_os_str().as_encoded_bytes().contains(&0) && paths.len() < 64,
            "invalid file selection"
        );
        paths.push(path);
    }
    ensure!(!paths.is_empty(), "no selected files");
    Ok(paths)
}

#[cfg(target_os = "linux")]
fn read(text_only: bool) -> Result<Clip> {
    selection(text_only, None)
}

#[cfg(target_os = "linux")]
const TYPES: [&str; 5] = [
    "text/uri-list",
    "image/png",
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/plain",
];

#[cfg(target_os = "linux")]
fn decode(name: &str, data: Vec<u8>) -> Result<Clip> {
    match name {
        "image/png" => png(data),
        "text/uri-list" => Ok(Clip::Files(local_files(std::str::from_utf8(&data)?)?)),
        _ => Ok(Clip::Text(String::from_utf8(data)?)),
    }
}

/// X11's PRIMARY selection is independent of CLIPBOARD. Only an explicit
/// URI list belonging to the active view is eligible for attachment. Never
/// interpret selected text (even text that looks like a path) as a file.
#[cfg(target_os = "linux")]
pub fn selected_files(window: u32) -> Result<Vec<PathBuf>> {
    match selection(false, Some(window))? {
        Clip::Files(files) => Ok(files),
        _ => bail!("expected a file selection"),
    }
}

#[cfg(target_os = "linux")]
pub fn selected_text(window: u32) -> Result<String> {
    match selection(true, Some(window))? {
        Clip::Text(text) => Ok(text),
        _ => bail!("expected a text selection"),
    }
}

#[cfg(target_os = "linux")]
fn selection(text_only: bool, source: Option<u32>) -> Result<Clip> {
    use rustix::event::{PollFd, PollFlags, poll};
    use std::time::{Duration, Instant};
    use x11rb::{
        COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
        connection::Connection,
        protocol::{Event, xproto::*},
    };
    let (conn, screen) = x11rb::connect(None)?;
    let win = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        conn.setup().roots[screen].root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?
    .check()?;
    let atom =
        |s: &str| -> Result<u32> { Ok(conn.intern_atom(false, s.as_bytes())?.reply()?.atom) };
    let clipboard = if source.is_some() {
        AtomEnum::PRIMARY.into()
    } else {
        atom("CLIPBOARD")?
    };
    let prop = atom("_CYBERHAND_PASTE")?;
    let incr = atom("INCR")?;
    let owner = conn.get_selection_owner(clipboard)?.reply()?.owner;
    ensure!(owner != NONE, "empty clipboard");
    if let Some(window) = source {
        // An unrelated program can still own PRIMARY after a focus change.
        // Accept only the active window or one of its own child widgets.
        let mut ancestor = owner;
        for _ in 0..32 {
            if ancestor == window || ancestor == conn.setup().roots[screen].root {
                break;
            }
            ancestor = conn.query_tree(ancestor)?.reply()?.parent;
        }
        ensure!(ancestor == window, "selection belongs to another window");
    }
    let end = Instant::now()
        + if source.is_some() {
            Duration::from_millis(650)
        } else {
            Duration::from_secs(4)
        };
    let next = || -> Result<Event> {
        loop {
            let timeout = end
                .checked_duration_since(Instant::now())
                .context("clipboard timeout")?;
            if let Some(event) = conn.poll_for_event()? {
                return Ok(event);
            }
            let mut fd = [PollFd::new(conn.stream(), PollFlags::IN)];
            ensure!(
                poll(&mut fd, Some(&timeout.try_into()?))? != 0,
                "clipboard timeout"
            );
        }
    };
    for name in TYPES {
        if (source.is_some() && !text_only && name != "text/uri-list")
            || (text_only && matches!(name, "text/uri-list" | "image/png"))
        {
            continue;
        }
        let target = atom(name)?;
        ensure!(
            conn.get_selection_owner(clipboard)?.reply()?.owner == owner,
            "clipboard changed"
        );
        conn.convert_selection(win, clipboard, target, prop, CURRENT_TIME)?;
        conn.flush()?;
        let available = loop {
            if let Event::SelectionNotify(e) = next()?
                && e.requestor == win
                && e.selection == clipboard
                && e.target == target
            {
                break e.property == prop;
            }
        };
        if !available {
            continue;
        }
        // ICCCM incremental transfers use deletion of each property as
        // acknowledgement. No polling or new requests while waiting.
        let read = |initial: bool| -> Result<GetPropertyReply> {
            let part = conn
                .get_property(true, win, prop, AtomEnum::ANY, 0, (MAX / 4) as u32)?
                .reply()?;
            ensure!(part.bytes_after == 0, "clipboard exceeds 32 MiB");
            // A selection owner can reply with fallback plain text even
            // after accepting a URI-list request. Only an explicitly
            // typed list can authorize path expansion. INCR announces the
            // transfer, so check the type of each actual data chunk too.
            if name == "text/uri-list" && !(initial && part.type_ == incr) {
                ensure!(part.type_ == target, "expected a file selection");
            }
            Ok(part)
        };
        let first = read(true)?;
        let data = if first.type_ == incr {
            let mut bytes = Vec::new();
            loop {
                if let Event::PropertyNotify(e) = next()?
                    && e.window == win
                    && e.atom == prop
                    && e.state == Property::NEW_VALUE
                {
                    let chunk = read(false)?;
                    if chunk.value.is_empty() {
                        break;
                    }
                    ensure!(
                        chunk.format == 8 && bytes.len() + chunk.value.len() <= MAX,
                        "invalid clipboard transfer"
                    );
                    bytes.extend_from_slice(&chunk.value);
                }
            }
            bytes
        } else {
            ensure!(first.format == 8, "invalid clipboard format");
            first.value
        };
        if source.is_some() {
            ensure!(
                conn.get_selection_owner(clipboard)?.reply()?.owner == owner,
                "selection changed"
            );
        }
        return decode(name, data);
    }
    bail!("unsupported clipboard content")
}

/// Copy a path only for an explicit click. Use text so pasting elsewhere
/// cannot accidentally move files or execute a shell operation.
#[cfg(windows)]
fn copy(window: &winit::window::Window, text: &str) -> Result<()> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
        anyhow::bail!("expected Win32");
    };
    let data = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: Transfer the moveable block to the system only on success.
    // Opening with our real HWND makes the application the clipboard owner.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        ensure!(!block.is_null(), "cannot allocate clipboard text");
        let ptr = GlobalLock(block);
        if ptr.is_null() {
            GlobalFree(block);
            anyhow::bail!("cannot initialize clipboard text");
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u16>(), data.len());
        GlobalUnlock(block);
        let mut transferred = false;
        if OpenClipboard(handle.hwnd.get() as _) != 0 {
            transferred =
                EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT.into(), block).is_null();
            CloseClipboard();
        }
        if !transferred {
            GlobalFree(block);
            anyhow::bail!("cannot copy path");
        }
    }
    Ok(())
}

/// A selection must survive dismissal of the result window. This worker
/// owns only the path and an input-only window. It sleeps in the X server
/// until another clipboard owner replaces it, at which point both go away.
#[cfg(target_os = "linux")]
fn copy(_: &winit::window::Window, text: &str) -> Result<()> {
    offer(text)
}

#[cfg(target_os = "linux")]
fn offer(text: &str) -> Result<()> {
    use x11rb::{
        COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
        connection::Connection,
        protocol::{Event, xproto::*},
        wrapper::ConnectionExt as _,
    };
    let (conn, screen) = x11rb::connect(None)?;
    let win = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        conn.setup().roots[screen].root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )?
    .check()?;
    let atom =
        |name: &str| -> Result<u32> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let selection = atom("CLIPBOARD")?;
    let targets = atom("TARGETS")?;
    let types = [
        targets,
        atom("UTF8_STRING")?,
        atom("text/plain;charset=utf-8")?,
        atom("text/plain")?,
    ];
    conn.set_selection_owner(win, selection, CURRENT_TIME)?
        .check()?;
    ensure!(
        conn.get_selection_owner(selection)?.reply()?.owner == win,
        "clipboard busy"
    );
    let bytes = text.as_bytes().to_vec();
    std::thread::Builder::new()
        .name("clipboard-owner".into())
        .spawn(move || {
            while let Ok(event) = conn.wait_for_event() {
                let request = match event {
                    Event::SelectionClear(e) if e.selection == selection => break,
                    Event::SelectionRequest(e) if e.owner == win && e.selection == selection => e,
                    _ => continue,
                };
                let key = if request.property == NONE {
                    request.target
                } else {
                    request.property
                };
                let ok = if request.target == targets {
                    conn.change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        key,
                        AtomEnum::ATOM,
                        &types,
                    )
                    .is_ok()
                } else if types[1..].contains(&request.target) {
                    conn.change_property8(
                        PropMode::REPLACE,
                        request.requestor,
                        key,
                        request.target,
                        &bytes,
                    )
                    .is_ok()
                } else {
                    false
                };
                let reply = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection,
                    target: request.target,
                    property: if ok { key } else { NONE },
                };
                if conn
                    .send_event(false, request.requestor, EventMask::NO_EVENT, reply)
                    .is_err()
                    || conn.flush().is_err()
                {
                    break;
                }
            }
        })?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn read(text_only: bool) -> Result<Clip> {
    unsafe extern "C" {
        fn ch_paste(text_only: bool, kind: *mut i32, len: *mut usize) -> *mut u8;
    }
    let mut kind = 0;
    let mut len = 0;
    // SAFETY: the pasteboard bridge returns a malloc-owned copy capped at
    // MAX. Release it before parsing text, file lists or image metadata.
    let raw = unsafe { ch_paste(text_only, &mut kind, &mut len) };
    ensure!(!raw.is_null(), "no supported clipboard content");
    let data = unsafe { std::slice::from_raw_parts(raw, len).to_vec() };
    unsafe { libc::free(raw.cast()) };
    match kind {
        0 => Ok(Clip::Text(String::from_utf8(data)?)),
        1 => Ok(Clip::Files(serde_json::from_slice(&data)?)),
        2 => png(data),
        _ => anyhow::bail!("unknown macOS pasteboard format"),
    }
}

#[cfg(target_os = "macos")]
fn copy(_: &winit::window::Window, text: &str) -> Result<()> {
    unsafe extern "C" {
        fn ch_copy(bytes: *const u8, len: usize) -> bool;
    }
    // SAFETY: the native string copies all bytes synchronously.
    ensure!(
        unsafe { ch_copy(text.as_ptr(), text.len()) },
        "cannot write the macOS pasteboard"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_late_read_cannot_take_a_newer_send_even_at_the_same_destination() {
        let earlier = Pending::new(41).ticket;
        let mut current = Pending::new(41);
        current.defer();
        let owner = current.ticket;
        let mut slot = Some(current);
        assert!(earlier.take(&mut slot).is_none());
        assert_eq!(
            owner.take(&mut slot).unwrap().finish(41),
            AfterPaste::Submit
        );
        assert!(owner.take(&mut slot).is_none());
    }

    #[test]
    fn only_the_original_unedited_paste_can_release_one_submit() {
        use super::{AfterPaste, Pending};
        let mut editor = Pending::new(41);
        editor.defer();
        editor.defer();
        assert_eq!(editor.finish(41), AfterPaste::Submit);
        let mut reply = Pending::new(());
        reply.defer();
        reply.edited();
        reply.defer();
        assert_eq!(reply.finish(()), AfterPaste::Discard);
        let mut late = Pending::new(41);
        late.defer();
        assert_eq!(late.finish(42), AfterPaste::DestinationChanged);
        assert_eq!(Pending::new(41).finish(41), AfterPaste::Insert);
    }

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn clipboard_file_entries_must_be_local_and_preserve_order() -> Result<()> {
        let paths =
            local_files("# GNOME\r\nfile:///tmp/with%20space\r\nfile://localhost/tmp/second\r\n")?;
        assert_eq!(
            paths,
            [
                PathBuf::from("/tmp/with space"),
                PathBuf::from("/tmp/second")
            ]
        );
        for uri in [
            "file:relative.txt",
            "file://remote/file",
            "file:///tmp/a%00b",
            "https://example.org/f",
            "file:///tmp/a?b",
            "",
        ] {
            assert!(local_files(uri).is_err());
        }
        Ok(())
    }

    #[test]
    fn clipboard_image_is_bounded_before_preview_decode() {
        assert!(png(b"plain text".to_vec()).is_err());
        assert!(png(b"\x89PNG\r\n\x1a\n".to_vec()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn uncompressed_clipboard_bitmap_converts_to_png() -> Result<()> {
        let mut dib = vec![0; 44];
        for i in [0, 4, 8] {
            dib[i] = if i == 0 { 40 } else { 1 };
        }
        dib[12] = 1;
        dib[14] = 24;
        dib[40..].copy_from_slice(&[90, 60, 30, 0]);
        let Clip::Image(bytes) = bitmap(&dib)? else {
            panic!()
        };
        assert_eq!(
            image::load_from_memory(&bytes)?.to_rgb8().as_raw(),
            &[30, 60, 90]
        );
        dib[16] = 1;
        assert!(bitmap(&dib).is_err());
        Ok(())
    }
}

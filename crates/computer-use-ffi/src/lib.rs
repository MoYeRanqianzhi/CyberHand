//! Versioned C boundary for the in-process desktop engine. No model,
//! launcher, IPC service or application event loop is involved. See
//! include/cyberhand.h for the ownership and thread rules.
use anyhow::{Context, Result, ensure};
use desktop_core::{
    Action, Computer, Options, Request, Response,
    desktop::{self, Cancellation, Region, ScreenCapture},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr::{self, null_mut},
    thread::{self, ThreadId},
};
use tokio::runtime::{Builder, Runtime};

const ABI: u32 = 1;
const OK: i32 = 0;
const STOPPED: i32 = 1;
const CANCELLED: i32 = 2;
const ERROR: i32 = -1;
const PANIC: i32 = -2;
const MAX_REQUEST: usize = 1 << 20;

/// A counted, borrowed range. Even text need not end with a NUL.
#[repr(C)]
#[derive(Default)]
pub struct Bytes {
    data: *const u8,
    len: usize,
}

impl From<&[u8]> for Bytes {
    fn from(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self::default();
        }
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct Frame {
    pixels: Bytes,
    stride: usize,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
}

pub struct Controller {
    owner: ThreadId,
    computer: Computer,
    runtime: Runtime,
}

pub struct Capture {
    owner: ThreadId,
    screen: ScreenCapture,
    region: Region,
}

pub struct Signal(Cancellation);

pub struct Receipt {
    status: i32,
    json: Vec<u8>,
    jpeg: Option<Vec<u8>>,
}

impl Receipt {
    fn new(status: i32, info: Value) -> Self {
        Self {
            status,
            json: info.to_string().into_bytes(),
            jpeg: None,
        }
    }

    fn response(response: Response) -> Self {
        let code = if response.user_stopped() {
            STOPPED
        } else if response.cancelled() {
            CANCELLED
        } else if response.info["status"] == "ok" {
            OK
        } else {
            ERROR
        };
        let mut receipt = Self::new(code, response.info);
        receipt.jpeg = response.jpeg;
        receipt
    }
}

// No exception crosses the native boundary. Failure messages never
// expose a Rust panic payload. Even a payload with a panicking destructor
// cannot unwind through the fallback.
fn guard<T>(work: impl FnOnce() -> T, fallback: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        std::mem::forget(payload);
        fallback()
    })
}

fn call(work: impl FnOnce() -> Result<Receipt>) -> *mut Receipt {
    guard(
        || {
            let result = work().unwrap_or_else(|error| {
                Receipt::new(
                    ERROR,
                    json!({"status":"error", "error":format!("{error:#}")}),
                )
            });
            Box::into_raw(Box::new(result))
        },
        || {
            Box::into_raw(Box::new(Receipt {
                status: PANIC,
                json: br#"{"status":"error","error":"desktop library panic"}"#.to_vec(),
                jpeg: None,
            }))
        },
    )
}

// SAFETY: The host owns a readable byte array for the call duration.
// Validate the size before constructing a Rust slice, even for non-null
// pointers. A null/empty pair is allowed only for an optional argument.
unsafe fn bytes<'a>(data: *const u8, len: usize) -> Result<&'a [u8]> {
    ensure!(
        !data.is_null() && (1..=MAX_REQUEST).contains(&len),
        "invalid byte range"
    );
    Ok(unsafe { std::slice::from_raw_parts(data, len) })
}

fn check_owner(owner: ThreadId) -> Result<()> {
    ensure!(
        owner == thread::current().id(),
        "use the handle on its creating thread"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: Action,
    #[serde(default)]
    options: Options,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Selection {
    display: Option<String>,
    region: Option<Region>,
}

/// ABI major, independent of product releases.
#[unsafe(no_mangle)]
pub extern "C" fn ch_abi_version() -> u32 {
    ABI
}

/// Construct a reusable controller. No desktop is opened until needed.
///
/// # Safety
/// The home bytes must be readable and out must be a writable pointer
/// slot. No output slot may overlap input data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_open(
    version: u32,
    home: *const u8,
    length: usize,
    out: *mut *mut Controller,
) -> *mut Receipt {
    call(|| {
        ensure!(!out.is_null(), "missing controller output");
        // SAFETY: out points to a writable slot, initially uninitialized.
        unsafe { out.write(null_mut()) };
        ensure!(version == ABI, "incompatible ABI major");
        // SAFETY: The input range is borrowed only for this call.
        let path = std::str::from_utf8(unsafe { bytes(home, length)? })?;
        ensure!(!path.contains('\0'), "invalid home");
        let handle = Box::new(Controller {
            owner: thread::current().id(),
            computer: Computer::new(PathBuf::from(path))?,
            runtime: Builder::new_current_thread().enable_all().build()?,
        });
        let receipt = Receipt::new(OK, json!({"status":"ok", "abi":ABI}));
        // SAFETY: Transfer the handle only after complete initialization.
        unsafe { out.write(Box::into_raw(handle)) };
        Ok(receipt)
    })
}

/// Execute the typed action in a UTF-8 JSON envelope. File output is
/// deliberately absent. A successful screenshot owns its original JPEG.
///
/// # Safety
/// The controller must be live, exclusive and on its creating thread.
/// The input and optional signal must stay valid throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_execute(
    handle: *mut Controller,
    data: *const u8,
    length: usize,
    signal: *const Signal,
) -> *mut Receipt {
    call(|| {
        ensure!(!handle.is_null(), "missing controller");
        // SAFETY: Only inspect the immutable thread ID until affinity is
        // established. Never lend the desktop to another runtime thread.
        check_owner(unsafe { ptr::addr_of!((*handle).owner).read() })?;
        let handle = unsafe { &*handle };
        let cmd: Command = serde_json::from_slice(unsafe { bytes(data, length)? })?;
        let request = Request::new(cmd.action, cmd.options)?;
        // SAFETY: A signal contains only the shared cancellation flag
        // and notifier. Concurrent cancellation is explicitly supported.
        let answer = if let Some(cancel) = unsafe { signal.as_ref() } {
            handle
                .runtime
                .block_on(handle.computer.execute_cancellable(request, &cancel.0))
        } else {
            handle.runtime.block_on(handle.computer.execute(request))
        };
        Ok(Receipt::response(answer))
    })
}

/// Create an independent raw BGRA stream. Region coordinates are absolute
/// desktop pixels, including when an output ID is supplied for validation.
///
/// # Safety
/// data must point to length readable bytes or be null with length zero.
/// out must point to an independent writable handle slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_capture_open(
    version: u32,
    data: *const u8,
    length: usize,
    out: *mut *mut Capture,
) -> *mut Receipt {
    call(|| {
        ensure!(!out.is_null(), "missing capture output");
        unsafe { out.write(null_mut()) };
        ensure!(version == ABI, "incompatible ABI major");
        let selection = if data.is_null() && length == 0 {
            Selection::default()
        } else {
            // SAFETY: The host retains the input throughout deserialization.
            serde_json::from_slice::<Selection>(unsafe { bytes(data, length)? })?
        };
        let display = desktop::displays()?
            .into_iter()
            .find(|d| {
                if let Some(id) = &selection.display {
                    *id == d.id
                } else {
                    selection.region.map_or(d.primary, |r| d.contains(r.at))
                }
            })
            .context("display unavailable")?;
        let region = selection.region.unwrap_or_else(|| display.bounds());
        let screen = ScreenCapture::for_region(&display, region)?;
        // A stream can use the native GPU path where it is supported.
        // Do not add a GPU runtime dependency to a one-shot operation.
        #[cfg(windows)]
        let screen = {
            let mut screen = screen;
            screen.prepare_stream();
            screen
        };
        let handle = Box::new(Capture {
            owner: thread::current().id(),
            screen,
            region,
        });
        let receipt = Receipt::new(
            OK,
            json!({
                "status":"ok","display":display.id,"origin":region.at,
                "width":region.size[0],"height":region.size[1],"format":"bgra8"
            }),
        );
        // SAFETY: Successful open transfers exactly one owned handle.
        unsafe { out.write(Box::into_raw(handle)) };
        Ok(receipt)
    })
}

/// Reuse the native capture buffer. Successful reads do not construct
/// a receipt or allocate a JSON document for each frame.
///
/// # Safety
/// The capture must be live and exclusive on this thread. out points
/// to writable storage disjoint from the capture. The prior frame expires
/// on entry, even if this call fails.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_capture_next(capture: *mut Capture, out: *mut Frame) -> i32 {
    guard(
        || {
            if out.is_null() {
                return ERROR;
            }
            // SAFETY: Return an empty view on failure. No old pointer escapes.
            unsafe { out.write(Frame::default()) };
            if capture.is_null()
                || check_owner(unsafe { ptr::addr_of!((*capture).owner).read() }).is_err()
            {
                return ERROR;
            }
            let capture = unsafe { &mut *capture };
            let Region {
                at: [x, y],
                size: [w, h],
            } = capture.region;
            let Ok(pixels) = capture.screen.frame() else {
                return ERROR;
            };
            // SAFETY: The native frame outlives this call, until the next
            // read or destruction. No owned allocation is transferred here.
            unsafe {
                out.write(Frame {
                    pixels: pixels.into(),
                    stride: w as usize * 4,
                    width: w as u32,
                    height: h as u32,
                    x,
                    y,
                })
            };
            OK
        },
        || PANIC,
    )
}

/// # Safety
/// Pass a live result, or null. No concurrent destruction is allowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_result_status(result: *const Receipt) -> i32 {
    unsafe { result.as_ref() }.map_or(ERROR, |r| r.status)
}

/// # Safety
/// The returned bytes are immutable and valid until result destruction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_result_json(result: *const Receipt) -> Bytes {
    unsafe { result.as_ref() }.map_or_else(Bytes::default, |r| r.json.as_slice().into())
}

/// # Safety
/// The result must remain live for all reads of the returned JPEG.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_result_jpeg(result: *const Receipt) -> Bytes {
    unsafe { result.as_ref() }
        .and_then(|r| r.jpeg.as_deref())
        .map_or_else(Bytes::default, Into::into)
}

/// Allocate one permanent cancellation signal for any number of workers.
#[unsafe(no_mangle)]
pub extern "C" fn ch_cancel_new() -> *mut Signal {
    guard(
        || Box::into_raw(Box::new(Signal(Cancellation::default()))),
        null_mut,
    )
}

/// # Safety
/// A live signal may be shared between threads. Its owner must wait
/// until all callers have returned before freeing it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ch_cancel(signal: *const Signal) -> i32 {
    guard(
        || {
            let Some(signal) = (unsafe { signal.as_ref() }) else {
                return ERROR;
            };
            signal.0.cancel();
            OK
        },
        || PANIC,
    )
}

// The creator checks its object's thread before reclaiming ownership.
// A rejected close leaves the handle valid for the creator to release.
macro_rules! destroy {
    ($function:ident, $ty:ty, $can_drop:expr) => {
        /// Release a handle. A null pointer is a no-op.
        ///
        /// # Safety
        /// The pointer must come from the matching constructor and
        /// have no outstanding users. It cannot be used after success.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $function(value: *mut $ty) -> i32 {
            guard(
                || {
                    if value.is_null() {
                        return OK;
                    }
                    // SAFETY: The exclusive allocation came from Box::into_raw.
                    if !($can_drop)(unsafe { &*value }) {
                        return ERROR;
                    }
                    drop(unsafe { Box::from_raw(value) });
                    OK
                },
                || PANIC,
            )
        }
    };
}

destroy!(ch_close, Controller, |c: &Controller| check_owner(c.owner)
    .is_ok());
destroy!(ch_capture_close, Capture, |c: &Capture| check_owner(
    c.owner
)
.is_ok());
destroy!(ch_result_free, Receipt, |_: &Receipt| true);
destroy!(ch_cancel_free, Signal, |_: &Signal| true);

//! FSEvents watches an entire test tree without opening one fd for each
//! source file. A notification invalidates the existing bounded snapshot,
//! so dropped or coalesced native events cannot lose individual changes.
use anyhow::{Result, ensure};
use std::{
    ffi::{CString, c_char, c_void},
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::Arc,
};
use tokio::sync::Notify;

type Object = *mut c_void;
#[repr(C)]
struct Context {
    version: isize,
    info: Object,
    retain: Option<extern "C" fn(Object) -> Object>,
    release: Option<extern "C" fn(Object)>,
    describe: Option<extern "C" fn(Object) -> Object>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithFileSystemRepresentation(allocator: Object, text: *const c_char)
    -> Object;
    fn CFArrayCreate(
        allocator: Object,
        values: *const Object,
        count: isize,
        callbacks: Object,
    ) -> Object;
    fn CFRelease(object: Object);
    fn dispatch_queue_create(label: *const c_char, attr: Object) -> Object;
    fn dispatch_release(object: Object);
}

// Keep each framework's declarations on its own extern block. The
// FSEvents symbols are exported by CoreServices, not CoreFoundation.
#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: Object,
        callback: extern "C" fn(Object, Object, usize, Object, *const u32, *const u64),
        context: *mut Context,
        paths: Object,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> Object;
    fn FSEventStreamSetDispatchQueue(stream: Object, queue: Object);
    fn FSEventStreamStart(stream: Object) -> u8;
    fn FSEventStreamStop(stream: Object);
    fn FSEventStreamInvalidate(stream: Object);
    fn FSEventStreamRelease(stream: Object);
}

// FSEvents retains and releases the context itself. In-flight callbacks
// cannot outlive this Arc even when the watcher is reconfigured mid-event.
extern "C" fn retain(info: Object) -> Object {
    unsafe { Arc::increment_strong_count(info.cast::<Notify>()) };
    info
}
extern "C" fn release(info: Object) {
    unsafe { Arc::decrement_strong_count(info.cast::<Notify>()) };
}
extern "C" fn changed(_: Object, info: Object, _: usize, _: Object, _: *const u32, _: *const u64) {
    unsafe { &*info.cast::<Notify>() }.notify_one();
}

pub(super) struct Signal {
    stream: Object,
    queue: Object,
    root: Object,
    wake: Arc<Notify>,
}
impl Signal {
    pub fn new(root: &Path) -> Result<Self> {
        let path = CString::new(root.as_os_str().as_bytes())?;
        let wake = Arc::new(Notify::new());
        let mut context = Context {
            version: 0,
            info: Arc::as_ptr(&wake).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            describe: None,
        };
        // SAFETY: the path stays retained by Signal since the one-element
        // array intentionally has no ownership callbacks. FSEvents copies
        // context before returning. Pair all partial acquisitions on error.
        unsafe {
            let null = ptr::null_mut();
            let root = CFStringCreateWithFileSystemRepresentation(null, path.as_ptr());
            ensure!(!root.is_null(), "invalid test directory");
            let paths = CFArrayCreate(null, &root, 1, null);
            if paths.is_null() {
                CFRelease(root);
                anyhow::bail!("cannot allocate test path");
            }
            // SinceNow with WatchRoot and FileEvents. Do not ignore the
            // host's own writes because inline tests can edit their inputs.
            let stream = FSEventStreamCreate(
                null,
                changed,
                &mut context,
                paths,
                u64::MAX,
                0.05,
                0x04 | 0x10,
            );
            CFRelease(paths);
            if stream.is_null() {
                CFRelease(root);
                anyhow::bail!("cannot watch test directory");
            }
            let queue = dispatch_queue_create(c"dev.cyberhand.test.watch".as_ptr(), null);
            if queue.is_null() {
                FSEventStreamRelease(stream);
                CFRelease(root);
                anyhow::bail!("cannot create test event queue");
            }
            FSEventStreamSetDispatchQueue(stream, queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                CFRelease(root);
                anyhow::bail!("cannot start FSEvents. Check the test directory");
            }
            Ok(Self {
                stream,
                queue,
                root,
                wake,
            })
        }
    }
    pub async fn wait(&mut self) -> Result<()> {
        self.wake.notified().await;
        Ok(())
    }
}
impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: a Signal is only created for a started stream. Invalidate
        // it before releasing either its queue or its directory string.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            dispatch_release(self.queue);
            CFRelease(self.root);
        }
    }
}

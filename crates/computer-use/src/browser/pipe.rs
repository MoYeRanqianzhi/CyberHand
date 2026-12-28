//! Firefox's Juggler and the WebKit inspector exchange NUL-terminated
//! JSON on two inherited descriptors. Keep the browser pipes private to
//! the launching process. There is no TCP listener or auxiliary driver.
use super::launch::Leader;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    thread,
};
#[cfg(target_os = "linux")]
use tokio::process::Command;
use tokio::sync::mpsc;

const LIMIT: usize = 64 << 20;

pub(super) struct Pipe {
    pub input: mpsc::Receiver<Result<Value>>,
    pub output: mpsc::Sender<Value>,
}

// A single reader owns partial frames. Cancelling a pending browser
// operation must never leave the next reader in the middle of a message.
fn receive(reader: &mut impl BufRead) -> Result<Value> {
    let mut data = Vec::new();
    reader.take((LIMIT + 1) as u64).read_until(0, &mut data)?;
    ensure!(data.len() <= LIMIT, "browser message exceeds 64 MiB");
    if data.pop() != Some(0) {
        bail!("browser debugging pipe closed")
    }
    serde_json::from_slice(&data).context("invalid browser pipe message")
}

impl Pipe {
    fn open(
        reader: impl Read + Send + 'static,
        mut writer: impl Write + Send + 'static,
    ) -> Result<Self> {
        let (events, input) = mpsc::channel(16);
        let (output, mut requests) = mpsc::channel::<Value>(16);
        // Blocking OS pipes need one independent reader and writer. A
        // full outgoing pipe must not prevent reading a renderer event.
        // Neither worker polls or occupies a Tokio runtime worker at idle.
        let failed = events.clone();
        thread::Builder::new()
            .name("browser-out".into())
            .spawn(move || {
                while let Some(value) = requests.blocking_recv() {
                    let result = (|| -> Result<()> {
                        let mut frame = serde_json::to_vec(&value)?;
                        ensure!(frame.len() < LIMIT, "browser command exceeds 64 MiB");
                        frame.push(0);
                        writer.write_all(&frame)?;
                        Ok(())
                    })();
                    if let Err(e) = result {
                        let _ = failed.blocking_send(Err(e));
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("browser-in".into())
            .spawn(move || {
                let mut reader = BufReader::new(reader);
                loop {
                    let message = receive(&mut reader);
                    let done = message.is_err();
                    if events.blocking_send(message).is_err() || done {
                        break;
                    }
                }
            })?;
        Ok(Self { input, output })
    }
}

// The browser may close both halves using shutdown(2). Pass sockets,
// outside the range being remapped, and keep CLOEXEC on the originals.
#[cfg(target_os = "linux")]
pub(super) fn spawn(cmd: &mut Command) -> Result<(Leader, Pipe)> {
    use std::os::{fd::AsRawFd, unix::net::UnixStream};
    let (parent, child) = UnixStream::pair()?;
    let remote = rustix::io::fcntl_dupfd_cloexec(&child, 5)?;
    let raw = remote.as_raw_fd();
    // SAFETY: dup2 is async-signal-safe. The source is held open by
    // this frame until spawn returns. Only the child gets descriptors 3
    // and 4 and neither instantiates a temporary Rust owner for them.
    unsafe {
        cmd.pre_exec(move || {
            unsafe extern "C" {
                fn dup2(from: i32, to: i32) -> i32;
            }
            if dup2(raw, 3) < 0 || dup2(raw, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let leader = Leader::spawn(cmd)?;
    Ok((leader, Pipe::open(parent.try_clone()?, parent)?))
}

#[cfg(windows)]
pub(super) use windows::spawn;

#[cfg(windows)]
mod windows {
    use super::{Leader, Pipe};
    use crate::windows_job::Group;
    use anyhow::{Result, ensure};
    use std::{
        ffi::OsStr,
        fs::File,
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::{null, null_mut},
    };
    use tokio::process::Command;
    use windows_sys::Win32::{
        Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle},
        System::Threading::*,
    };

    struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);

    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: the initialized list is dropped before the backing
            // buffer, handles and job stored in the caller's stack frame.
            unsafe { DeleteProcThreadAttributeList(self.0) }
        }
    }

    fn inheritable(file: &impl AsRawHandle) -> io::Result<OwnedHandle> {
        let mut handle = null_mut();
        // SAFETY: duplicate only our pipe ends and null device. The
        // original handles in the parent remain non-inheritable.
        unsafe {
            let here = GetCurrentProcess();
            if DuplicateHandle(
                here,
                file.as_raw_handle(),
                here,
                &mut handle,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(handle))
        }
    }

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    fn quoted(line: &mut Vec<u16>, arg: &OsStr) -> Result<()> {
        // CreateProcessW receives one UTF-16 string. Always surround
        // each argument with quotes. Backslashes are literal until a
        // quote follows them. Double the run there and add one more
        // slash for a literal quote inside a JSON setting.
        if !line.is_empty() {
            line.push(32);
        }
        line.push(34);
        let mut slashes = 0;
        for ch in arg.encode_wide() {
            ensure!(ch != 0, "invalid browser launch argument");
            if ch == 92 {
                slashes += 1;
                continue;
            }
            let count = if ch == 34 { 2 * slashes + 1 } else { slashes };
            line.extend(std::iter::repeat_n(92, count));
            slashes = 0;
            line.push(ch);
        }
        line.extend(std::iter::repeat_n(92, 2 * slashes));
        line.push(34);
        Ok(())
    }

    #[test]
    fn quote_browser_settings_as_one_argument() -> Result<()> {
        let mut line = Vec::new();
        for field in [
            r"C:\Program Files\browser.exe",
            r#"--webkit-settings={"Fill":"a \" --test"}"#,
            r"C:\temp\",
        ] {
            quoted(&mut line, OsStr::new(field))?;
        }
        assert_eq!(
            String::from_utf16(&line)?,
            r#""C:\Program Files\browser.exe" "--webkit-settings={\"Fill\":\"a \\\" --test\"}" "C:\temp\\""#
        );
        assert!(quoted(&mut line, OsStr::new("bad\0value")).is_err());
        Ok(())
    }

    pub(in crate::browser) fn spawn(cmd: &mut Command) -> Result<(Leader, Pipe)> {
        let cmd = cmd.as_std();
        let exe = wide(cmd.get_program());
        // Descriptor widths follow the browser's architecture. Windows
        // shares the low 32 bits of a kernel handle across WOW64.
        let mut binary = 0;
        // SAFETY: exe is a NUL-terminated absolute path and binary is a
        // writable DWORD. GetBinaryTypeW returns 0 for Win32, 6 for Win64.
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::GetBinaryTypeW(exe.as_ptr(), &mut binary)
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        ensure!(matches!(binary, 0 | 6), "unsupported browser binary type");
        let mut line = Vec::new();
        for arg in std::iter::once(cmd.get_program()).chain(cmd.get_args()) {
            quoted(&mut line, arg)?;
        }
        line.push(0);
        let mut env = Vec::new();
        for (key, value) in cmd.get_envs() {
            if let Some(value) = value {
                env.extend(
                    key.encode_wide()
                        .chain([61])
                        .chain(value.encode_wide())
                        .chain([0]),
                );
            }
        }
        env.push(0);

        let (child_in, writer) = io::pipe()?;
        let (reader, child_out) = io::pipe()?;
        let sink = File::options().read(true).write(true).open("NUL")?;
        let job = Group::create()?;
        let jobs = [job.handle().as_raw_handle()];
        let ends = [
            inheritable(&sink)?,
            inheritable(&sink)?,
            inheritable(&sink)?,
            inheritable(&child_in)?,
            inheritable(&child_out)?,
        ];
        let handles = ends.each_ref().map(AsRawHandle::as_raw_handle);
        // Both browser shells use the Windows C runtime's file descriptor
        // table. Its inherited layout is a 32-bit count, one flag byte per
        // descriptor, then unaligned native handles. FOPEN=1, FPIPE=8,
        // FDEV=64. StartupInfo's standard handles alone cannot set fd 3/4.
        let mut crt = Vec::from(5i32.to_le_bytes());
        crt.extend_from_slice(&[65, 65, 65, 9, 9]);
        for handle in handles {
            let value = handle as usize as u64;
            crt.extend_from_slice(&value.to_le_bytes()[..if binary == 6 { 8 } else { 4 }])
        }
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: the attribute list references two fixed-size arrays
        // kept alive through CreateProcessW. Inheritance is restricted to
        // this exact list, including during parallel browser launches.
        let process = unsafe {
            let mut bytes = 0;
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
            ensure!(bytes > 0, "browser attribute size unavailable");
            let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let raw = buffer.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(raw, 2, 0, &mut bytes) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            let list = Attributes(raw);
            for (attr, values) in [
                (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles[..]),
                (PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs[..]),
            ] {
                if UpdateProcThreadAttribute(
                    list.0,
                    0,
                    attr as usize,
                    values.as_ptr().cast(),
                    size_of_val(values),
                    null_mut(),
                    null(),
                ) == 0
                {
                    return Err(io::Error::last_os_error().into());
                }
            }
            let si = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW {
                    cb: size_of::<STARTUPINFOEXW>() as u32,
                    dwFlags: STARTF_USESTDHANDLES,
                    hStdInput: handles[0],
                    hStdOutput: handles[1],
                    hStdError: handles[2],
                    cbReserved2: crt.len() as u16,
                    lpReserved2: crt.as_mut_ptr(),
                    ..Default::default()
                },
                lpAttributeList: list.0,
            };
            if CreateProcessW(
                exe.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                env.as_ptr().cast(),
                null(),
                &si.StartupInfo,
                &mut info,
            ) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            drop(OwnedHandle::from_raw_handle(info.hThread));
            OwnedHandle::from_raw_handle(info.hProcess)
        };
        drop(ends);
        let leader = Leader::Native { process, _job: job };
        Ok((leader, Pipe::open(reader, writer)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::{Browser, BrowserPreference, Engine, Launch, Locator};
    use serde_json::json;

    // Test the public entry point including descriptor inheritance, page
    // initialization and shutdown. The target runs with a private profile.
    async fn exercise(engine: Engine, path: &str) -> Result<()> {
        let mut launch = Launch {
            browser: engine,
            executable: Some(
                std::env::var_os(path)
                    .context("set the browser executable")?
                    .into(),
            ),
            ..Default::default()
        };
        if engine == Engine::Firefox {
            launch.firefox_user_prefs.insert(
                "general.useragent.override".into(),
                BrowserPreference::Text("Test browser/1.0".into()),
            );
        } else {
            launch
                .webkit_settings
                .insert("TabsToLinks".into(), BrowserPreference::Flag(true));
        }
        let mut browser = Browser::launch(launch).await?;
        let first = browser.selected().to_string();
        let page = browser.page(None)?;
        assert_eq!(page.evaluate("1+2").await?, 3);
        // Observe preferences through document behavior on the initial
        // page, including Windows JSON argument quoting.
        if engine == Engine::Firefox {
            assert_eq!(
                page.evaluate("navigator.userAgent").await?,
                "Test browser/1.0"
            );
        } else {
            page.evaluate(r##"document.body.innerHTML='<input><a href="#link">Next</a><button>Last</button>'; document.querySelector('input').focus()"##).await?;
            page.press("Tab").await?;
            assert_eq!(
                page.evaluate("document.activeElement.localName").await?,
                "a"
            );
        }
        page.goto("data:text/html,<title>Native</title><input><button onclick='document.title=this.textContent'>Apply</button>").await?;
        assert_eq!(page.title().await?, "Native");
        assert_eq!(
            page.evaluate("Promise.resolve({a:[2]})").await?,
            json!({"a":[2]})
        );
        let button = Locator::role("button", Some("Apply"));
        assert_eq!(page.count(&button).await?, 1);
        page.click(&button).await?;
        assert_eq!(page.title().await?, "Apply");
        page.evaluate(r#"new Promise((resolve, reject) => {
            const url = URL.createObjectURL(new Blob(["self.value=6;postMessage('ready')"], {type:'application/javascript'}))
            window.worker = new Worker(url)
            worker.onmessage = () => resolve(true)
            worker.onerror = reject
        })"#).await?;
        let workers = page.workers();
        assert_eq!(workers.len(), 1);
        let worker = &workers[0].id;
        assert_eq!(
            page.evaluate_worker(worker, "Promise.resolve(self.value * 7)")
                .await?,
            42
        );
        let image = browser.execute(json!({"action":"screenshot"})).await?;
        assert!(
            image["result"]["base64"]
                .as_str()
                .is_some_and(|b| b.starts_with("iVBOR"))
        );
        let second = browser.new_page(Some("private")).await?;
        assert_ne!(first, second);
        assert_eq!(browser.context_name(&second), Some("private"));
        browser
            .page(None)?
            .goto("data:text/html,<title>Other</title>")
            .await?;
        assert_eq!(browser.page(None)?.title().await?, "Other");
        assert!(
            browser
                .page(None)?
                .evaluate_worker(worker, "self.value")
                .await
                .is_err()
        );
        browser.select(&first).await?;
        assert_eq!(browser.page(None)?.title().await?, "Apply");
        browser.close_context("private").await?;
        assert!(browser.page(Some(&second)).is_err());
        // An empty context acquires its device before the first page.
        // Changing a private copy leaves the catalog and sibling intact.
        let mut phone = crate::browser::devices()["Pixel 10"].clone();
        phone.viewport.width = 410;
        browser.new_context("phone").await?;
        browser.emulate_device(Some("phone"), &phone).await?;
        browser.new_page(Some("phone")).await?;
        let mobile = browser.page(None)?;
        mobile
            .goto(
                "data:text/html,<meta name=viewport content='width=device-width,initial-scale=1'>",
            )
            .await?;
        assert_eq!(
            mobile
                .evaluate("[innerWidth,innerHeight,devicePixelRatio,navigator.userAgent]")
                .await?,
            json!([410, 732, 3, phone.user_agent])
        );
        assert_eq!(crate::browser::devices()["Pixel 10"].viewport.width, 360);
        browser.close_context("phone").await?;
        browser.select(&first).await?;
        assert_ne!(
            browser.page(None)?.evaluate("navigator.userAgent").await?,
            phone.user_agent
        );
        let third = browser.new_page(None).await?;
        browser.close_page(&third).await?;
        assert!(browser.page(Some(&third)).is_err());
        if engine == Engine::Firefox {
            // A silent Juggler launch keeps the application alive
            // between independent requests, including at zero tabs.
            browser.close_page(&first).await?;
            assert!(browser.tabs().is_empty());
            browser.new_page(None).await?;
            assert_eq!(browser.tabs().len(), 1);
            assert_eq!(browser.page(None)?.evaluate("40+2").await?, 42);
        }
        browser.close().await
    }
    #[tokio::test]
    #[ignore = "requires a Juggler browser"]
    async fn firefox_inspector() -> Result<()> {
        exercise(Engine::Firefox, "CH_TEST_FIREFOX").await
    }
    #[tokio::test]
    #[ignore = "requires a WebKit inspector build"]
    async fn webkit_inspector() -> Result<()> {
        exercise(Engine::WebKit, "CH_TEST_WEBKIT").await
    }
}

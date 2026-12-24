//! Model-visible facts about this run. Keep them out of user instructions,
//! local history and checkpoints so the next decision sees fresh counters.
use crate::config::Cost;
use cyberhand_model_api::Usage;
use std::{fmt::Write, time::Instant};

pub(crate) use platform::{os, timezone};

/// Allow for the clock, counters and optional pricing before collecting a
/// view. The loop budgets the actual rendered text before sending it.
pub(crate) const STATUS_RESERVE: u64 = 128;

/// Only client-driven inference has a turn number. Neither a video frame
/// nor a batch of streamed commands identifies a model turn.
pub(crate) fn begin(text: &mut String, started: Instant, turn: Option<usize>) {
    text.push_str("<runtime>\n");
    if let Some(local) = platform::local_time() {
        writeln!(text, "Local time: {local}").unwrap();
    }
    if let Some(number) = turn {
        writeln!(text, "Turn: {number}").unwrap();
    }
    let seconds = started.elapsed().as_secs();
    writeln!(text, "Elapsed time: {}m {}s", seconds / 60, seconds % 60).unwrap();
}

/// A worker can use a different deployment from its parent. Keep window,
/// prices and cumulative billing tied to the run that owns this observation.
pub(crate) struct Status<'a> {
    pub started: Instant,
    pub turn: usize,
    pub context_tokens: u64,
    pub window: Option<u64>,
    pub usage: Usage,
    pub price: Option<&'a Cost>,
}

impl Status<'_> {
    pub fn render<'a>(
        self,
        notices: &[String],
        jobs: impl IntoIterator<Item = (&'a str, &'a str, Option<&'a str>)>,
    ) -> String {
        let mut text = String::new();
        for notice in notices {
            writeln!(text, "{notice}").unwrap();
        }
        begin(&mut text, self.started, Some(self.turn));
        let tokens = self.context_tokens;
        if let Some(window) = self.window {
            writeln!(
                text,
                "Context: {tokens} / {window} tokens ({:.2}%, estimated)",
                tokens as f64 * 100.0 / window as f64
            )
            .unwrap();
        } else {
            writeln!(text, "Context: {tokens} tokens (estimated)").unwrap();
        }
        let u = self.usage;
        writeln!(
            text,
            "Total input: {} tokens\nCached input: {} tokens\nTotal output: {} tokens",
            u.input_tokens, u.cached_input_tokens, u.output_tokens
        )
        .unwrap();
        if u.cache_write_tokens > 0 {
            writeln!(text, "Cache writes: {} tokens", u.cache_write_tokens).unwrap();
        }
        if let Some(cost) = self.price.and_then(|price| cost(price, u)) {
            // The model catalog prices tokens. A hosted search can have
            // a separate price that cannot be inferred from token usage.
            if u.web_search_requests > 0 || u.web_fetch_requests > 0 {
                writeln!(
                    text,
                    "Estimated token cost: ${cost:.6} (excludes hosted tools)"
                )
                .unwrap();
            } else {
                writeln!(text, "Total cost: ${cost:.6} (estimated)").unwrap();
            }
        }
        // A summary can omit the launch receipt. Keep the current control
        // handle distinct from the conversation that survives this run.
        for (kind, id, session) in jobs {
            write!(text, "Active task: {kind} {id}").unwrap();
            if let Some(session) = session {
                write!(text, " (session {session})").unwrap();
            }
            text.push('\n');
        }
        text.push_str("</runtime>");
        text
    }
}

/// Providers include cache hits and writes in input. Count each token once
/// and omit the estimate when prices for the consumed categories are unknown.
fn cost(price: &Cost, u: Usage) -> Option<f64> {
    let uncached = u
        .input_tokens
        .checked_sub(u.cached_input_tokens)?
        .checked_sub(u.cache_write_tokens)?;
    let mut total = 0.;
    for (tokens, rate) in [
        (uncached, price.input),
        (u.cached_input_tokens, price.cache_read),
        (u.cache_write_tokens, price.cache_write),
        (u.output_tokens, price.output),
    ] {
        if tokens > 0 {
            total += tokens as f64 * rate?;
        }
    }
    price
        .input
        .or(price.output)
        .or(price.cache_read)
        .or(price.cache_write)?;
    Some(total / 1_000_000.)
}

#[cfg(windows)]
mod platform {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Foundation::SYSTEMTIME,
            System::{
                SystemInformation::{GetLocalTime, OSVERSIONINFOEXW},
                SystemServices::{TIME_ZONE_ID_DAYLIGHT, VER_NT_WORKSTATION},
                Time::{
                    DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation,
                    TIME_ZONE_ID_INVALID,
                },
            },
        },
    };

    pub(crate) fn os() -> String {
        let mut info = OSVERSIONINFOEXW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
            ..Default::default()
        };
        // RtlGetVersion selects the extended structure by its size. Desktop
        // Windows 11 and Windows Server can report the same NT 10.0 build.
        if unsafe { RtlGetVersion((&raw mut info).cast()) } != 0 {
            return "Windows".into();
        }
        if u32::from(info.wProductType) == VER_NT_WORKSTATION
            && (info.dwMajorVersion, info.dwMinorVersion) == (10, 0)
        {
            let version = if info.dwBuildNumber >= 22000 { 11 } else { 10 };
            return format!("Windows {version} (build {})", info.dwBuildNumber);
        }
        format!(
            "Windows NT {}.{} (build {})",
            info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
        )
    }

    fn zone() -> Option<(DYNAMIC_TIME_ZONE_INFORMATION, i32)> {
        let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
        // Windows bias is added to local time to obtain UTC.
        let state = unsafe { GetDynamicTimeZoneInformation(&mut info) };
        if state == TIME_ZONE_ID_INVALID {
            return None;
        }
        let bias = info.Bias
            + if state == TIME_ZONE_ID_DAYLIGHT {
                info.DaylightBias
            } else {
                info.StandardBias
            };
        Some((info, -bias))
    }

    pub(crate) fn timezone() -> Option<String> {
        let key = zone()?.0.TimeZoneKeyName;
        let end = key.iter().position(|c| *c == 0).unwrap_or(key.len());
        (end > 0).then(|| String::from_utf16_lossy(&key[..end]))
    }

    pub(super) fn local_time() -> Option<String> {
        let (_, offset) = zone()?;
        let mut t = SYSTEMTIME::default();
        // GetLocalTime fills a caller-owned SYSTEMTIME synchronously.
        unsafe { GetLocalTime(&mut t) };
        let sign = if offset < 0 { '-' } else { '+' };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            offset.abs() / 60,
            offset.abs() % 60
        ))
    }
}

#[cfg(unix)]
mod platform {
    use std::{env, fs, mem::MaybeUninit};

    pub(crate) fn os() -> String {
        fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines().find_map(|line| {
                    line.strip_prefix("PRETTY_NAME=")
                        .map(|v| v.trim_matches('"').to_owned())
                })
            })
            .unwrap_or_else(|| env::consts::OS.to_owned())
    }

    pub(crate) fn timezone() -> Option<String> {
        if let Ok(name) = env::var("TZ") {
            return (!name.is_empty()).then_some(name);
        }
        let path = fs::canonicalize("/etc/localtime").ok()?;
        Some(path.to_str()?.split_once("/zoneinfo/")?.1.to_owned())
    }

    pub(super) fn local_time() -> Option<String> {
        let mut time = MaybeUninit::<libc::tm>::uninit();
        // localtime_r applies the host's current DST rule and writes only
        // to this call's buffer. Never read the buffer if conversion failed.
        let t = unsafe {
            let now = libc::time(std::ptr::null_mut());
            if libc::localtime_r(&now, time.as_mut_ptr()).is_null() {
                return None;
            }
            time.assume_init()
        };
        let offset = t.tm_gmtoff / 60;
        let sign = if offset < 0 { '-' } else { '+' };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec,
            offset.abs() / 60,
            offset.abs() % 60
        ))
    }
}

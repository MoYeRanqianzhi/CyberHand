//! A script owns only data and promises. The host installs a fixed list of
//! operations for this invocation and services their requests on its own
//! thread. No desktop lease, model client or filesystem handle enters JS.
use anyhow::{Result, anyhow, ensure};
use psychoscript::{HostFunction, HostValue, Limits, ProgramOptions, Returned, Runtime};
use serde_json::{Value, json};
use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot};

pub(crate) const SOURCE_BYTES: usize = 128 << 10;
const CALLS: usize = 4096;
const PENDING: usize = 64;

/// The name is captured at registration. Arguments can never select a
/// hidden operation, even if a script reassigns a property of `tools`.
pub(crate) struct Call {
    pub name: &'static str,
    pub args: Value,
    pub reply: oneshot::Sender<Result<Value, Value>>,
}

pub(crate) enum Event {
    Call(Call),
    Done(Result<Value>),
}

/// Count a promise when created, including those the program discards
/// before its first await. A dropped response cannot turn a partial
/// operation into a successful script receipt.
#[derive(Default)]
struct Budget {
    calls: AtomicUsize,
    pending: AtomicUsize,
}

impl Budget {
    fn function(self: &Arc<Self>, name: &'static str, tx: mpsc::Sender<Call>) -> HostValue {
        let budget = self.clone();
        HostFunction::new(move |args, _| {
            let fail =
                |message: &str| Returned::Now(Err(HostValue::from(format!("{name}: {message}"))));
            if budget.calls.fetch_add(1, Ordering::Relaxed) >= CALLS {
                return fail("4096 calls per script");
            }
            if budget.pending.load(Ordering::Relaxed) >= PENDING {
                return fail("at most 64 outstanding calls. Await earlier work first.");
            }
            let args = match args.as_slice() {
                [] => json!({}),
                [value @ HostValue::Object(_)] => value.to_json().expect("plain object"),
                _ => return fail("supply one argument object"),
            };
            if args.to_string().len() > SOURCE_BYTES {
                return fail("arguments exceed 128 KiB");
            }
            // Enqueue in JS invocation order. Only the owning host can
            // dispatch, and it polls script completion before queued work.
            let (reply, rx) = oneshot::channel();
            if tx.try_send(Call { name, args, reply }).is_err() {
                return Returned::Now(Err(HostValue::Interrupt));
            }
            let budget = budget.clone();
            budget.pending.fetch_add(1, Ordering::Relaxed);
            Returned::Pending(Box::pin(async move {
                let receipt = rx.await.map_err(|_| HostValue::Interrupt)?;
                budget.pending.fetch_sub(1, Ordering::Relaxed);
                receipt
                    .as_ref()
                    .map(HostValue::from_json)
                    .map_err(HostValue::from_json)
            }))
        })
        .into()
    }
}

pub(crate) struct Script {
    rx: mpsc::Receiver<Call>,
    running: Pin<Box<dyn Future<Output = Result<Value>>>>,
}

impl Script {
    pub fn new(code: String, args: Value, tools: Vec<&'static str>) -> Result<Self> {
        ensure!(!code.trim().is_empty(), "empty script");
        ensure!(code.len() <= SOURCE_BYTES, "script exceeds 128 KiB");
        ensure!(
            args.to_string().len() <= SOURCE_BYTES,
            "args exceed 128 KiB"
        );
        let (tx, rx) = mpsc::channel(PENDING);
        let budget = Arc::new(Budget::default());
        let functions = budget.clone();
        let runtime = Runtime::make()
            // Psychoscript moves sustained computation to its worker and
            // suspends while waiting on Rust. Keep the desktop listener
            // responsive even if the program never calls the host.
            .limits(Limits {
                max_source_bytes: Some(SOURCE_BYTES),
                max_heap_bytes: Some(32 << 20),
                max_output_bytes: Some(4096),
                max_result_bytes: Some(60 << 10),
                max_value_depth: Some(48),
                max_array_length: Some(262_144),
                max_steps: Some(10_000_000),
                slice_ms: Some(1500),
                ..Limits::default()
            })
            .globals(move |_| {
                let methods = tools
                    .iter()
                    .map(|&name| (name, functions.function(name, tx.clone())));
                [
                    ("tools", HostValue::object(methods)),
                    ("args", HostValue::from_json(&args)),
                    ("require", HostValue::Undefined),
                ]
            });
        let running = Box::pin(async move {
            let output = runtime
                .execute_async(code.as_str(), &ProgramOptions::default())
                .await?;
            let value = output.json().map_err(|error| {
                let site = error
                    .location
                    .map(|(line, col)| format!(" at {line}:{col}"))
                    .unwrap_or_default();
                let message = error.message_lossy();
                anyhow!(
                    "{}{site}: {}",
                    error.kind,
                    &message[..message.floor_char_boundary(message.len().min(1024))]
                )
            })?;
            ensure!(
                budget.pending.load(Ordering::Relaxed) == 0,
                "script finished with pending calls. Await each promise and check for partial effects before retrying."
            );
            Ok(value)
        });
        Ok(Self { rx, running })
    }

    /// Dropping this future between polls leaves the interpreter intact.
    /// Dropping the Script itself interrupts it and closes every reply.
    pub async fn next(&mut self) -> Event {
        tokio::select! {
            biased;
            result = &mut self.running => Event::Done(result),
            Some(call) = self.rx.recv() => Event::Call(call),
        }
    }

    /// Already issued sibling requests can share the host's ordinary
    /// scheduler. Waiting for a full group would deadlock sequential JS.
    pub fn queued(&mut self) -> Option<Call> {
        self.rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn evaluate(code: &str) -> Result<Value> {
        let mut script = Script::new(code.into(), json!({"n":3}), vec!["read"])?;
        loop {
            match script.next().await {
                Event::Done(value) => return value,
                Event::Call(call) => {
                    assert_eq!(call.name, "read");
                    let _ = call.reply.send(Ok(call.args));
                }
            }
        }
    }

    #[tokio::test]
    async fn only_installed_methods_cross_the_boundary() -> Result<()> {
        let result = evaluate(
            r#"
            const files = await Promise.all([1,2].map(n => tools.read({n:n+args.n})))
            return [files, Object.keys(tools), typeof process, typeof fetch, typeof require]
        "#,
        )
        .await?;
        assert_eq!(
            result,
            json!([[{"n":4},{"n":5}],["read"],"undefined","undefined","undefined"])
        );
        assert!(evaluate("return await tools.run({})").await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn early_return_and_runaway_work_cannot_report_success() {
        let error = evaluate("tools.read({}); return true").await.unwrap_err();
        assert!(error.to_string().contains("pending"), "{error}");
        assert!(evaluate("return 'x'.repeat(65536)").await.is_err());
        assert!(evaluate("while(true){}").await.is_err());
        let err = evaluate("const a = 1;\nreturn unknown(a)")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at 2:"), "{err}");
    }
}

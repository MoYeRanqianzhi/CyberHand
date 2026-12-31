//! Display metadata belongs to one request. Never put it into tool results,
//! the replayable journal, compaction input or the model's runtime status.
use crate::session::{Session, title};
use cyberhand_model_api::{Client, Prompt, Usage};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    task::{AbortHandle, JoinHandle},
};

/// A display title can contain personal information. The activity summary
/// only describes observable work, never model reasoning or tool arguments.
#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Activity {
    pub title: Option<String>,
    pub summary: String,
}

#[derive(Default)]
struct Display {
    activity: Activity,
    manual: bool,
    abort: Option<AbortHandle>,
}

#[derive(Default)]
struct Shared {
    display: Mutex<Display>,
    changed: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// The editor and the agent see the same last value. Notifications contain
/// no copies of text and never hold a UI or desktop lock while posting.
#[derive(Clone, Default)]
pub(crate) struct Live(Arc<Shared>);

impl Live {
    pub fn snapshot(&self) -> Activity {
        self.0.display.lock().unwrap().activity.clone()
    }

    pub fn listen(&self, changed: impl Fn() + Send + Sync + 'static) {
        let _ = self.0.changed.set(Box::new(changed));
    }

    pub(crate) fn notify(&self) {
        if let Some(changed) = self.0.changed.get() {
            changed();
        }
    }

    pub fn rename(&self, name: String) {
        self.set_title(Some(name), true);
    }

    fn set_title(&self, name: Option<String>, manual: bool) {
        let mut display = self.0.display.lock().unwrap();
        if manual {
            display.manual = true;
            if let Some(job) = display.abort.take() {
                job.abort();
            }
        } else if display.manual {
            return;
        }
        if display.activity.title != name {
            display.activity.title = name;
            drop(display);
            self.notify();
        }
    }
}

/// The first accepted provider turn can name a new main conversation or
/// standalone desktop task. Child and delegated work share the calling
/// task's presentation without triggering an extra request per pointer.
#[derive(Default)]
pub(crate) struct Naming {
    pub live: Live,
    store: Option<PathBuf>,
    background: Option<Handle>,
    task: Option<JoinHandle<Option<Usage>>>,
}

impl Naming {
    pub fn prepare(
        &mut self,
        log: &Session,
        request: &str,
        generate: bool,
        background: Option<Handle>,
    ) {
        let Some(store) = log
            .log_path()
            .parent()
            .and_then(|sessions| sessions.parent())
        else {
            return;
        };
        let existing = title::lookup(store, &log.id);
        if generate
            && matches!(existing, Ok(None))
            && log.archived_goal().is_none()
            && !log.history.iter().any(|e| e.role == "user")
        {
            self.store = Some(store.to_owned());
            self.background = background;
        }
        let subject = existing
            .ok()
            .flatten()
            .or_else(|| title::local_title(log.goal(request)));
        self.live.set_title(subject, false);
    }

    pub fn start(&mut self, client: &Client, id: &str, prompt: &Prompt<'_>) {
        let Some(store) = self.store.take() else {
            return;
        };
        if self.live.0.display.lock().unwrap().manual {
            return;
        }
        let Ok(request) = client.title_request(id, prompt) else {
            return;
        };
        let id = id.to_owned();
        let live = self.live.clone();
        let work = async move {
            let (name, usage) = request.await.ok()?;
            // Do not let a slow disk delay a model event or a stop key.
            // name_if_missing rechecks under the index lock even when a
            // foreground rename raced a write already submitted to the OS.
            if let Ok(Ok(name)) =
                tokio::task::spawn_blocking(move || title::name_if_missing(&store, &id, &name))
                    .await
            {
                live.set_title(Some(name), false);
            }
            Some(usage)
        };
        let handle = self.background.clone().unwrap_or_else(Handle::current);
        let task = handle.spawn(work);
        let mut display = self.live.0.display.lock().unwrap();
        if display.manual {
            task.abort();
        } else {
            display.abort = Some(task.abort_handle());
            self.task = Some(task);
        }
    }

    /// Called only on normal completion, after restoring native input.
    /// Harness has an application reactor and can deliver the result
    /// immediately. A short-lived CLI gives a pending answer bounded time
    /// to reach disk. A title failure never changes the action receipt.
    pub async fn finish(&mut self, receipt: &mut Value) {
        if let Some(job) = &mut self.task
            && (job.is_finished() || self.background.is_none())
        {
            match tokio::time::timeout(Duration::from_secs(3), &mut *job).await {
                Ok(Ok(Some(usage))) if usage != Usage::default() => {
                    receipt["title_usage"] = json!(usage);
                }
                Err(_) => job.abort(),
                _ => {}
            }
        }
        // Only the app-owned request may outlive its foreground task.
        self.task.take();
        if let Some(title) = self.live.snapshot().title {
            receipt["title"] = json!(title);
        }
    }
}

impl Drop for Naming {
    fn drop(&mut self) {
        // A stop, failed task or abandoned caller cannot leave an extra
        // model request running. Dropping a JoinHandle alone detaches it.
        if let Some(job) = &self.task {
            job.abort();
        }
    }
}

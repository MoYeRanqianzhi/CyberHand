//! A session has one transport for its entire lifetime. Identity,
//! scheduling, file checks, debugging and stop requests live above this
//! boundary. Only a native browser can lend its own debugger to a server.
use super::{Browser, Engine, Extension};
use anyhow::{Result, bail};
use cyberhand_computer_use::browser::{PlaywrightBrowser, Tab};
use serde_json::Value;

pub(super) enum Session {
    Native(Box<Browser>),
    Playwright(Box<PlaywrightBrowser>),
}

impl Session {
    pub fn native(&self) -> Result<&Browser> {
        match self {
            Self::Native(b) => Ok(b),
            Self::Playwright(_) => bail!("this operation requires a native browser connection"),
        }
    }
    pub fn native_mut(&mut self) -> Result<&mut Browser> {
        match self {
            Self::Native(b) => Ok(b),
            Self::Playwright(_) => bail!("this operation requires a native browser connection"),
        }
    }
    pub fn id(&self) -> &str {
        match self {
            Self::Native(b) => b.id(),
            Self::Playwright(b) => b.id(),
        }
    }
    pub fn connected(&self) -> bool {
        match self {
            Self::Native(b) => b.connected(),
            Self::Playwright(b) => b.connected(),
        }
    }
    pub fn product(&self) -> &str {
        match self {
            Self::Native(b) => b.product(),
            Self::Playwright(b) => b.version(),
        }
    }
    pub fn user_agent(&self) -> String {
        match self {
            Self::Native(b) => b.user_agent(),
            Self::Playwright(b) => b.user_agent().into(),
        }
    }
    pub fn engine(&self) -> Engine {
        match self {
            Self::Native(b) => b.engine(),
            Self::Playwright(b) => b.engine(),
        }
    }
    pub fn tabs(&self) -> Vec<Tab> {
        match self {
            Self::Native(b) => b.tabs(),
            Self::Playwright(b) => b.tabs(),
        }
    }
    // Contexts can be published without a single tab. Synchronize
    // workers on connection and explicit refresh, independently of
    // whichever page happens to be selected at that moment.
    pub fn service_workers(&self, contexts: &Value) -> Value {
        let mut groups = serde_json::Map::new();
        if self.extension().is_none() && self.engine() == Engine::Chromium {
            let names = contexts
                .as_object()
                .into_iter()
                .flat_map(|c| c.keys())
                .map(String::as_str);
            let default = matches!(self, Self::Native(_)).then_some("");
            for name in names.chain(default) {
                let workers = match self {
                    Self::Native(b) => b.service_workers(Some(name)),
                    Self::Playwright(b) => b.service_workers(Some(name)),
                };
                if let Ok(workers) = workers {
                    groups.insert(name.to_owned(), serde_json::json!(workers));
                }
            }
        }
        Value::Object(groups)
    }
    pub fn selected(&self) -> &str {
        match self {
            Self::Native(b) => b.selected(),
            Self::Playwright(b) => b.selected(),
        }
    }
    pub fn context_id(&self, name: Option<&str>) -> Result<String> {
        match self {
            Self::Native(b) => b.context_id(name),
            Self::Playwright(b) => b.context_id(name).map(str::to_owned),
        }
    }
    pub fn context_name(&self, tab: &str) -> Option<&str> {
        match self {
            Self::Native(b) => b.context_name(tab),
            Self::Playwright(b) => b.context_name(tab),
        }
    }
    pub fn extension(&self) -> Option<Extension> {
        self.native().ok()?.extension()
    }
    pub fn is_bound(&self) -> bool {
        self.native().is_ok_and(Browser::is_bound)
    }
    pub fn server_activity(&self) -> Option<(usize, std::time::Instant)> {
        self.native().ok()?.server_activity()
    }
    pub fn check_tab(&self, tab: &str) -> Result<()> {
        match self {
            Self::Native(b) => {
                b.page(Some(tab))?;
            }
            Self::Playwright(b) => {
                b.page(Some(tab))?;
            }
        }
        Ok(())
    }
    // Capture the attachment while the original session is locked.
    // A selected-tab change during inspection cannot redirect this wait.
    pub fn wait_closed(&self, tab: &str) -> Result<std::pin::Pin<Box<dyn Future<Output = ()>>>> {
        if tab.is_empty() {
            return Ok(Box::pin(std::future::pending()));
        }
        match self {
            Self::Native(b) => Ok(Box::pin(b.page(Some(tab))?.wait_closed())),
            Self::Playwright(b) => Ok(Box::pin(b.page(Some(tab))?.wait_closed())),
        }
    }
    pub fn release_input(&self, tab: &str) {
        match self {
            Self::Native(b) => {
                if let Ok(page) = b.page(Some(tab)) {
                    page.release_input()
                }
            }
            Self::Playwright(b) => {
                if let Ok(page) = b.page(Some(tab)) {
                    page.release_input()
                }
            }
        }
    }
    pub fn document_id(&self, tab: &str) -> Result<String> {
        match self {
            Self::Native(b) => b.page(Some(tab))?.document_id(),
            Self::Playwright(b) => b.page(Some(tab))?.document_id(),
        }
    }
    pub async fn url(&self, tab: &str) -> Result<String> {
        match self {
            Self::Native(b) => b.page(Some(tab))?.url().await,
            Self::Playwright(b) => Ok(b.page(Some(tab))?.info()?.url),
        }
    }
    pub async fn review_frame(
        &self,
        tab: &str,
        annotate: bool,
    ) -> Result<cyberhand_computer_use::browser::ReviewFrame> {
        match self {
            Self::Native(b) => Box::pin(b.page(Some(tab))?.review_frame(annotate)).await,
            Self::Playwright(b) => Box::pin(b.page(Some(tab))?.review_frame(annotate)).await,
        }
    }
    pub async fn execute(&mut self, request: Value) -> Result<Value> {
        match self {
            Self::Native(b) => Box::pin(b.execute(request)).await,
            Self::Playwright(b) => Box::pin(b.execute(request)).await,
        }
    }
    pub async fn close(self) -> Result<()> {
        match self {
            Self::Native(b) => Box::pin(b.close()).await,
            Self::Playwright(b) => b.close().await,
        }
    }
}

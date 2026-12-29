//! The inspector has a private, empty context on the same transport.
//! It is never added to the connection's published object table. Input
//! from the inspector belongs to its original document and generation,
//! so closing or navigating the window also revokes the controls.
use super::program::Program;
use crate::browser::{Browser, value, wire::Wire};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};
use uuid::Uuid;

const WINDOW: &str = "inspector";
const SOURCE: &str = include_str!("panel.js");

#[derive(Serialize)]
pub(super) struct View {
    pub mode: String,
    pub locator: String,
    pub lines: VecDeque<String>,
    pub error: String,
    // A refused pick makes no change to the program. Keep its message
    // separate from data loss, which must also block program export.
    pub hint: String,
    pub paused: Option<String>,
    pub armed: bool,
    pub call: String,
    #[serde(skip)]
    bytes: usize,
    #[serde(skip)]
    program: Program,
}

impl View {
    fn new(mode: &str, program: Program) -> Self {
        Self {
            mode: mode.into(),
            locator: String::new(),
            lines: VecDeque::new(),
            error: String::new(),
            hint: String::new(),
            paused: None,
            armed: false,
            call: String::new(),
            bytes: 0,
            program,
        }
    }

    pub fn source(&self) -> String {
        self.program.render(&self.lines)
    }

    fn payload(&self) -> Value {
        let mut view = json!(self);
        view["source"] = json!(self.source());
        view
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes = 0;
        self.hint.clear();
        self.error.clear();
        self.locator.clear();
    }

    pub fn record(&mut self, event: &Value) {
        self.hint.clear();
        if event["event"] == "unavailable" {
            self.hint = "Cannot capture this assertion. Pick a smaller, non-sensitive target of the requested type.".into();
            return;
        }
        let Some(code) = event["code"].as_str().filter(|code| !code.is_empty()) else {
            return;
        };
        if event["event"] == "picked" {
            self.locator = code.into();
            return;
        }
        if event["event"] != "actionAdded"
            && let Some(previous) = self.lines.pop_back()
        {
            self.bytes -= previous.len();
        }
        self.bytes += code.len();
        self.lines.push_back(code.into());
        while self.lines.len() > 1024 || self.bytes > 512 << 10 {
            self.bytes -= self.lines.pop_front().unwrap().len();
            self.error = "Older actions were omitted at the recording limit.".into();
        }
    }
}

pub(in crate::browser::server) struct Command {
    pub id: Uuid,
    pub action: String,
}

pub(in crate::browser::server) struct Controls {
    pub sender: mpsc::Sender<Command>,
    pub receiver: mpsc::Receiver<Command>,
}

impl Default for Controls {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel(32);
        Self { sender, receiver }
    }
}

pub(super) struct Panel {
    pub id: Uuid,
    pub view: watch::Sender<View>,
    pub tracking: bool,
}

// A suspended setup or a failed renderer must dispose only this
// allocation. Keep the native identity private until disposal finishes.
struct Window(Option<Browser>);
impl Drop for Window {
    fn drop(&mut self) {
        let Some(mut browser) = self.0.take() else {
            return;
        };
        let Some(context) = browser.contexts.get(WINDOW).cloned() else {
            return;
        };
        tokio::spawn(async move {
            if !matches!(
                timeout(
                    Duration::from_secs(3),
                    Box::pin(browser.close_context(WINDOW))
                )
                .await,
                Ok(Ok(()))
            ) {
                browser.wire.release(
                    "",
                    "Target.disposeBrowserContext",
                    json!({"browserContextId":context}),
                );
            }
        });
    }
}

impl Panel {
    // A programmatic recording owns only the bounded document model.
    // No window, control channel, browser page or update task is needed.
    pub fn document(id: Uuid, program: Program) -> Self {
        Self {
            id,
            view: watch::channel(View::new("recording", program)).0,
            tracking: false,
        }
    }

    pub async fn open(
        host: &Browser,
        tx: mpsc::Sender<Command>,
        tracking: bool,
        mode: &str,
        program: Program,
    ) -> Result<Self> {
        let mut browser = host.view();
        browser.guest = true;
        browser.inspectors.clear();
        browser.contexts.clear();
        browser.download_dirs.clear();
        let mut window = Window(Some(browser));
        let browser = window.0.as_mut().unwrap();
        Box::pin(browser.new_page(Some(WINDOW))).await?;
        let page = browser.page(None)?;
        let initial = View::new(mode, program);
        let world = page.world(false).await?;
        let reply=page.call("Runtime.callFunctionOn",json!({
            "executionContextId":world,
            "functionDeclaration":format!("function(initial){{if(location.href==='about:blank'&&!window.opener)return ({SOURCE}\n)(initial)}}"),
            "arguments":[{"value":initial.payload()}],"returnByValue":false
        })).await?;
        let object = reply["result"]["objectId"]
            .as_str()
            .context("could not initialize the private inspector window")?
            .to_owned();
        let session = page.session.clone();
        let wire = browser.wire.clone();
        let (view, mut updates) = watch::channel(initial);
        let id = Uuid::new_v4();
        // A slow inspector only needs the most recent view. No renderer
        // request or idle timer blocks the peer's regular command loop.
        tokio::spawn(async move {
            let next = async {
                loop {
                    let response=wire.listen(&session,json!({
                        "objectId":object,"functionDeclaration":"function(){return this.next()}",
                        "awaitPromise":true,"returnByValue":true
                    }),|_|Ok(())).await?;
                    let action = value(response)?
                        .as_str()
                        .context("invalid inspector action")?
                        .to_owned();
                    if action == "close" || tx.send(Command { id, action }).await.is_err() {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            };
            tokio::select! {
                _=next=>{},
                _=refresh(&wire,&session,&object,&mut updates)=>{},
                _=wire.wait(|s|s.find(&session).is_none().then_some(()))=>{},
            }
            drop(window);
            let _ = tx
                .send(Command {
                    id,
                    action: "close".into(),
                })
                .await;
        });
        Ok(Self { id, view, tracking })
    }

    pub fn update_debug(&self, paused: Option<&str>, armed: bool, call: &str) {
        self.view.send_if_modified(|v| {
            let title = if self.tracking { call } else { "" };
            if v.paused.as_deref() == paused && v.armed == armed && v.call == title {
                return false;
            }
            v.paused = paused.map(str::to_owned);
            v.armed = armed;
            title.clone_into(&mut v.call);
            true
        });
    }
}

async fn refresh(
    wire: &Wire,
    session: &str,
    object: &str,
    updates: &mut watch::Receiver<View>,
) -> Result<()> {
    while updates.changed().await.is_ok() {
        let view = updates.borrow_and_update().payload();
        let response = wire
            .call(
                session,
                "Runtime.callFunctionOn",
                json!({
                    "objectId":object,"functionDeclaration":"function(view){this.render(view)}",
                    "arguments":[{"value":view}],"returnByValue":true
                }),
            )
            .await?;
        ensure!(
            response.get("exceptionDetails").is_none(),
            "inspector window stopped responding"
        );
    }
    Ok(())
}

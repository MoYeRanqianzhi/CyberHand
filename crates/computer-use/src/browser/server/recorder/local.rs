//! A native inspector shares the renderer registrations and the window
//! used by channel peers. Its controls are delivered in process, without
//! publishing a server or granting another browser client access.
use super::{Store, panel};
use crate::browser::Browser;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// Initial input capture mode of a private recorder window.
#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecorderMode {
    /// Show controls without installing an input listener.
    #[default]
    Idle,
    /// Intercept the chosen input and display its locator.
    Inspecting,
    /// Record input without suppressing the page's normal behavior.
    Recording,
}

/// Presentation and stepping options for [Browser::show_recorder].
/// Code stays in the window until the user explicitly copies it.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RecorderOptions {
    pub mode: RecorderMode,
    /// The recorder's output language, JavaScript by default.
    pub language: Option<String>,
    /// The attribute used when generating test ID locators.
    pub test_id_attribute_name: Option<String>,
    /// Stop before the next script action in this context.
    pub pause_on_next_statement: bool,
    /// Hide the current action title while recording.
    pub omit_call_tracking: bool,
}

struct Call {
    title: String,
    force: bool,
    resume: oneshot::Sender<()>,
}

#[derive(Clone)]
pub(in crate::browser) struct Inspector {
    calls: mpsc::Sender<Call>,
    stop: watch::Sender<()>,
}

impl Inspector {
    pub(in crate::browser) fn close(&self) {
        self.stop.send_replace(());
    }
}

// Bound both the control mailbox and the number of windows. Each
// continuation holds only the sender for its original native context.
impl Browser {
    /// Open an inspector for one owned context. Use a headed browser
    /// to operate it. Closing the window releases any pending step.
    pub async fn show_recorder(
        &mut self,
        context: Option<&str>,
        options: RecorderOptions,
    ) -> Result<()> {
        ensure!(
            self.extension.is_none() && !self.guest,
            "the recorder requires a browser-wide connection"
        );
        let id = self.context_id(context)?;
        self.inspectors.retain(|_, v| !v.calls.is_closed());
        if self.inspectors.contains_key(&id) {
            return Ok(());
        }
        ensure!(self.inspectors.len() < 8, "too many inspector windows");
        let mut browser = self.view();
        // Never retain our own sender, a peer's private windows or
        // unrelated download directories through the worker's view.
        browser.inspectors.clear();
        browser.contexts.clear();
        browser.download_dirs.clear();
        browser.contexts.insert(String::new(), id.clone());
        let run = Uuid::new_v4();
        let mut store = Store::default();
        let p = serde_json::to_value(&options)?;
        let attribute = options
            .test_id_attribute_name
            .as_deref()
            .unwrap_or("data-testid");
        Box::pin(store.start(&browser, run, "", attribute, true, &p)).await?;
        let (calls, rx) = mpsc::channel(32);
        let (stop, mut stopped) = watch::channel(());
        self.inspectors.insert(id, Inspector { calls, stop });
        tokio::spawn(async move {
            tokio::select! {
                _=stopped.changed()=>{},
                _=Box::pin(store.run_window(&browser,run,rx,options.pause_on_next_statement))=>{},
            }
            if let Some(registration) = store.active.remove("").and_then(|l| l.registration) {
                let effects = browser.wire.state(|s| s.remove_script(registration));
                browser.wire.release_all(effects);
            }
        });
        Ok(())
    }

    /// Dismiss the inspector for a particular context, if open.
    pub async fn close_recorder(&mut self, context: Option<&str>) -> Result<()> {
        if let Some(inspector) = self.inspectors.remove(&self.context_id(context)?) {
            inspector.close();
            // Wait until the actor has removed the listener. A follow-up
            // click must not be consumed by a stale picker.
            inspector.stop.closed().await;
        }
        Ok(())
    }

    pub(in crate::browser) async fn recorder_command(
        &mut self,
        tab: &str,
        p: &Value,
    ) -> Result<Value> {
        let name = if let Some(name) = p["context"].as_str() {
            Some(name.to_owned())
        } else {
            let id = self.page(Some(tab))?.context_id()?;
            let name = self.context_name(tab).map(String::from);
            ensure!(
                self.context_id(name.as_deref())? == id,
                "tab is outside the selected browser context"
            );
            name
        };
        let name = name.as_deref();
        if p["action"] == "close-recorder" {
            self.close_recorder(name).await?;
        } else {
            let options =
                serde_json::from_value(p.get("options").cloned().unwrap_or_else(|| json!({})))?;
            Box::pin(self.show_recorder(name, options)).await?;
        }
        Ok(Value::Null)
    }

    pub(in crate::browser) async fn inspector_before(&self, p: &Value) -> Result<()> {
        if self.inspectors.is_empty() || p["_debugInternal"] == true {
            return Ok(());
        }
        let tab = p["tab"].as_str().unwrap_or(&self.selected);
        let Some(inspector) = self.inspectors.get(&self.page(Some(tab))?.context_id()?) else {
            return Ok(());
        };
        let name = p["action"].as_str().unwrap_or_default();
        let (resume, ready) = oneshot::channel();
        let call = Call {
            title: name.chars().take(128).collect(),
            force: name == "inspector-pause",
            resume,
        };
        // No page or connection lock is held by the panel. The receiver
        // is also dropped on window teardown, releasing this call.
        if inspector.calls.send(call).await.is_ok() {
            let _ = ready.await;
        }
        Ok(())
    }
}

impl Store {
    async fn run_window(
        &mut self,
        browser: &Browser,
        run: Uuid,
        mut calls: mpsc::Receiver<Call>,
        mut armed: bool,
    ) {
        let mut pending: Option<Call> = None;
        let mut title = String::new();
        let ready = self.ready.clone();
        loop {
            let listener = self.active.get_mut("").unwrap();
            let panel = listener.panel.as_ref().unwrap();
            panel.update_debug(pending.as_ref().map(|p| p.title.as_str()), armed, &title);
            tokio::select! {
                _=ready.notified()=>listener.drain(|_,_|{}),
                _=async{
                    if let Some(call)=pending.as_mut(){
                        call.resume.closed().await
                    }else{std::future::pending().await}
                }=>{pending=None;}
                call=calls.recv()=>{
                    let Some(call)=call else {break};
                    if call.resume.is_closed(){continue}
                    title.clone_from(&call.title);
                    if pending.is_none() && (armed||call.force){
                        armed=false;
                        pending=Some(call);
                    }else{
                        let _=call.resume.send(());
                    }
                }
                command=self.controls.receiver.recv()=>{
                    let Some(command)=command else {break};
                    let action=command.action.as_str();
                    match action {
                        "close"=>break,
                        "requestPause" if pending.is_none()=>armed=true,
                        "resume"|"next"=>{
                            if let Some(call)=pending.take() {
                                armed=action=="next";
                                let _=call.resume.send(());
                            }
                        }
                        "clear"=>{
                            listener.last=None;
                            panel.view.send_modify(panel::View::clear);
                        }
                        "idle"|"inspecting"|"recording"=>{
                            if let Err(e)=Box::pin(self.change_mode(browser,run,"",action)).await{
                                let listener=&self.active[""];
                                listener.panel.as_ref().unwrap().view.send_modify(|v|{
                                    if listener.registration.is_none(){v.mode="idle".into()}
                                    v.error=e.to_string();
                                });
                            }
                        }
                        _=>{}
                    }
                }
            }
        }
    }
}

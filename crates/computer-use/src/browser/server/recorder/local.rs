//! A native inspector shares the renderer registrations and the window
//! used by channel peers. Its controls are delivered in process, without
//! publishing a server or granting another browser client access.
use super::{RecorderContextOptions, RecorderLaunchOptions, Store, panel};
use crate::browser::Browser;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// Initial input capture mode of a private recorder window.
#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecorderMode {
    /// Show controls without installing an input listener.
    #[default]
    Idle,
    /// Intercept the chosen input and display its locator.
    Inspecting,
    /// Record input without suppressing the page's normal behavior.
    Recording,
    /// Pick visible elements without triggering them.
    AssertingVisibility,
    /// Capture a non-sensitive element's normalized text.
    AssertingText,
    /// Capture a form field's value or checked state.
    AssertingValue,
    /// Capture the chosen element's portable accessibility tree.
    AssertingSnapshot,
}

/// Presentation and stepping options for [Browser::show_recorder].
/// Code stays private to the host and the inspector window.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RecorderOptions {
    pub mode: RecorderMode,
    /// The recorder's output language, JavaScript by default.
    pub language: Option<String>,
    /// The attribute used when generating test ID locators.
    pub test_id_attribute_name: Option<String>,
    /// Emulation defaults for the generated program, independent of the live context.
    pub device: Option<String>,
    /// Portable launch options to include in the exported program.
    pub launch_options: Option<RecorderLaunchOptions>,
    /// Portable context options overriding the chosen device in exported code.
    pub context_options: Option<RecorderContextOptions>,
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

/// A bounded view of one private inspector's recorded actions. The
/// view can outlive its window without retaining a browser connection.
pub struct RecorderOutput {
    stop: watch::Sender<()>,
    view: watch::Receiver<panel::View>,
}

impl RecorderOutput {
    /// Wait until the user closes the inspector or the context ends.
    pub async fn wait_closed(&self) {
        self.stop.closed().await
    }

    /// Stop accepting input and export the final statement list. Never
    /// present a truncated sequence as a complete recording.
    pub async fn finish(self) -> Result<Vec<String>> {
        self.complete().await?;
        Ok(self.view.borrow().lines.iter().cloned().collect())
    }

    /// Stop recording and return the complete source shown by the inspector
    /// together with its action count. No filesystem access is performed.
    pub async fn finish_program(self) -> Result<(String, usize)> {
        self.complete().await?;
        let snapshot = self.view.borrow();
        Ok((snapshot.source(), snapshot.lines.len()))
    }

    async fn complete(&self) -> Result<()> {
        self.stop.send_replace(());
        self.wait_closed().await;
        let snapshot = self.view.borrow();
        ensure!(snapshot.error.is_empty(), "{}", snapshot.error);
        Ok(())
    }
}

#[derive(Clone)]
pub(in crate::browser) struct Inspector {
    view: watch::Receiver<panel::View>,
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
        let view = store.active[""].panel.as_ref().unwrap().view.subscribe();
        let cursor = browser.event_cursor();
        self.inspectors.insert(id, Inspector { calls, stop, view });
        tokio::spawn(async move {
            tokio::select! {
                _=stopped.changed()=>{},
                _=Box::pin(store.run_window(&browser,run,rx,options.pause_on_next_statement,cursor))=>{},
            }
            // Closing the window can race the renderer's last input.
            // Drain before releasing the view retained by the host.
            if let Some(listener) = store.active.get_mut("") {
                listener.drain(|_, _| {});
            }
            if let Some(registration) = store.active.remove("").and_then(|l| l.registration) {
                let effects = browser.wire.state(|s| s.remove_script(registration));
                browser.wire.release_all(effects);
            }
        });
        Ok(())
    }

    /// Subscribe to the private recorder for this context. Only the
    /// embedding owner can obtain this handle, never a remote guest.
    pub fn recorder_output(&self, context: Option<&str>) -> Result<RecorderOutput> {
        ensure!(!self.guest, "a guest cannot export the host recorder");
        let panel = self
            .inspectors
            .get(&self.context_id(context)?)
            .context("no inspector for this context")?;
        Ok(RecorderOutput {
            stop: panel.stop.clone(),
            view: panel.view.clone(),
        })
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

impl super::Listener {
    // Consume signals in the same context as the recorder. A manual
    // top-level navigation before the first action is useful for replay.
    // Credentials, query strings, fragments and local paths stay private.
    fn panel_events(&mut self, events: Vec<crate::browser::BrowserEvent>) {
        if self.registration.is_none() || self.feed.picker.is_some() {
            return;
        }
        self.drain(|_, _| {});
        for item in events {
            let event = match item.event.as_str() {
                "close" => {
                    self.pages.remove(&item.tab);
                    continue;
                }
                "popup" => self.signal(&item.tab, "popup", item.data["id"].as_str()),
                "dialog" | "download" => self.signal(&item.tab, &item.event, None),
                "framenavigated" if self.last.is_none() && item.data.get("parentId").is_none() => {
                    let Some(url) = item.data["url"]
                        .as_str()
                        .and_then(|s| url::Url::parse(s).ok())
                    else {
                        continue;
                    };
                    if !matches!(url.scheme(), "http" | "https")
                        || !url.username().is_empty()
                        || url.password().is_some()
                        || url.query().is_some()
                        || url.fragment().is_some()
                    {
                        continue;
                    }
                    let alias = self.page(&item.tab);
                    let code =
                        self.language
                            .statement(&alias, "goto", &self.language.quote(url.as_str()));
                    json!({"event":"actionAdded","code":code})
                }
                _ => continue,
            };
            self.panel
                .as_ref()
                .unwrap()
                .view
                .send_modify(|view| view.record(&event));
        }
    }
}

impl Store {
    async fn run_window(
        &mut self,
        browser: &Browser,
        run: Uuid,
        mut calls: mpsc::Receiver<Call>,
        mut armed: bool,
        mut cursor: u64,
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
                batch=browser.wire.wait(|s| s.journal.advanced(cursor)
                    .then(||s.journal.channel_events(cursor,&browser.contexts)))=>{
                    match batch {
                        Ok(Ok(events))=>{
                            cursor=events.cursor;
                            listener.panel_events(events.events);
                        }
                        Ok(Err(error))=>{
                            cursor=browser.event_cursor();
                            panel.view.send_modify(|v|v.error=error.to_string());
                        }
                        Err(_)=>break,
                    }
                }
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
                        mode if super::panel_mode(mode)=>{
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

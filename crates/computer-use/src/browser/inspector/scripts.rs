//! Replace a document's ordered script list as a unit. Juggler exposes an
//! array of sources, while WebKit takes one bootstrap program per renderer.
//! Neither protocol can unregister a native binding. Share one transport
//! per world and explicitly revoke each logical name before teardown.
use super::super::record::WORLD;
use super::{Client, Scope, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Scripts {
    pub(super) updating: std::sync::Arc<tokio::sync::Mutex<()>>,
    next: u64,
    entries: BTreeMap<u64, (String, String)>,
    bindings: BTreeMap<String, String>,
    channels: BTreeMap<String, String>,
    position_unavailable: bool,
    // WebKit's page proxy resets permission grants, but an existing
    // document can retain a successful geolocation decision. Match
    // exact origins before the wildcard, just as the proxy does.
    geolocation: BTreeMap<String, bool>,
    // Binding and script installation are separate commands and may
    // interleave across peers. Pair by registration identity, never by
    // order or by the name of the shared isolated world.
    recorders: BTreeMap<u64, String>,
    pub(super) readers: BTreeMap<(i64, String), tokio::sync::oneshot::Sender<()>>,
}

impl Scripts {
    pub(super) fn recorders(&self) -> impl Iterator<Item = (&str, &str)> {
        self.recorders.iter().filter_map(|(id, name)| {
            let (world, source) = self.entries.get(id)?;
            (world == WORLD && self.bindings.get(name) == Some(world))
                .then_some((name.as_str(), source.as_str()))
        })
    }

    pub(super) fn active(&self, key: &str) -> bool {
        self.recorders().any(|(name, _)| name == key)
    }

    fn retire(&mut self, id: u64) {
        self.entries.remove(&id);
        if let Some(key) = self.recorders.remove(&id)
            && !self.active(&key)
        {
            self.readers.retain(|(_, name), _| *name != key);
        }
    }

    // The renderer supplies the execution context. Never let a document
    // name another world's channel or resurrect a removed callback.
    pub(super) fn delivery<'a>(
        &self,
        world: &str,
        channel: &str,
        data: &'a str,
    ) -> Option<(&'a str, &'a str)> {
        if self.channels.get(world)? != channel {
            return None;
        }
        let (name, payload) = data.split_once(':')?;
        (self.bindings.get(name)? == world).then_some((name, payload))
    }

    pub(super) fn main_channel(&self) -> Option<&str> {
        self.channels.get("").map(String::as_str)
    }

    // Only the external inspector lacks native page bindings. The
    // transport must be installed before the first startup script can
    // make a call, even if the host has not seen its frame event yet.
    pub(super) fn view_prelude(channel: &str) -> String {
        format!(
            "({})({});\n",
            include_str!("webview_queue.js"),
            json!(channel)
        )
    }

    fn prelude(&self, world: &str, webview: bool) -> String {
        let mut source = String::new();
        let Some(channel) = self.channels.get(world) else {
            return source;
        };
        if webview {
            source.push_str(&Self::view_prelude(channel));
        }
        for (name, scope) in &self.bindings {
            if scope != world {
                continue;
            }
            // Each wrapper holds its own receive/dispose methods. Capture
            // the native function now so replacing a public property does
            // not silently redirect previously installed handlers.
            source.push_str(&format!(
                "if(!Object.hasOwn(globalThis,{key}))Object.defineProperty(globalThis,{key},{{configurable:true,value:((send)=>payload=>send({key}+':'+payload))(globalThis[{port}])}});\n",
                key=json!(name),port=json!(channel)));
        }
        source
    }

    fn firefox(&self) -> Value {
        let mut scripts = vec![json!({"worldName":"CyberHand","script":"void 0"})];
        for world in self.channels.keys() {
            let script = self.prelude(world, false);
            if !script.is_empty() {
                scripts.push(json!({"worldName":world,"script":script}));
            }
        }
        for (world, source) in self.entries.values() {
            scripts.push(json!({"worldName":world,"script":source}));
        }
        json!({"scripts":scripts})
    }

    fn location_guard(&self) -> String {
        format!(
            "({})({},{});\n",
            include_str!("geolocation.js"),
            json!(self.geolocation),
            self.position_unavailable
        )
    }

    fn webkit(&self, webview: bool) -> Value {
        let mut source = self.prelude("", webview);
        if self.position_unavailable || self.geolocation.values().any(|allowed| *allowed) {
            source.push_str(&self.location_guard());
        }
        for (world, script) in self.entries.values() {
            if world.is_empty() {
                // A failure in one registration must not prevent the next
                // one from running. End line comments before the delimiter.
                source.push_str("try {\n");
                source.push_str(script);
                source.push_str("\n} catch (error) { queueMicrotask(()=>{throw error}) }\n");
            }
        }
        if source.is_empty() {
            json!({})
        } else {
            json!({"source":source})
        }
    }
}

impl Client {
    pub(super) async fn restore_webkit_scripts(&self, sid: &str, target: &str) -> Result<()> {
        let (channel, params) = self.page(sid, |page| {
            Ok((
                page.scripts.channels.get("").cloned(),
                page.scripts.webkit(self.webview),
            ))
        })?;
        let scope = Scope::Renderer(sid, target);
        if self.page(sid, |page| Ok(page.scripts.recorders().next().is_some()))? {
            self.webkit_world(scope, WORLD).await?;
        }
        if let Some(name) = channel
            && !self.webview
        {
            self.send(scope, "Runtime.addBinding", json!({"name":name}))
                .await?;
        }
        if params.get("source").is_some() {
            self.send(scope, "Page.setBootstrapScript", params).await?;
        }
        Ok(())
    }

    async fn refresh_scripts(&self, sid: &str) -> Result<()> {
        let ff = self.firefox;
        let params = self.page(sid, |page| {
            Ok(if ff {
                page.scripts.firefox()
            } else {
                page.scripts.webkit(self.webview)
            })
        })?;
        self.render(
            sid,
            if ff {
                "Page.setInitScripts"
            } else {
                "Page.setBootstrapScript"
            },
            params,
        )
        .await?;
        Ok(())
    }

    async fn binding(&self, sid: &str, p: &Value) -> Result<Value> {
        let world = p["executionContextName"].as_str().unwrap_or_default();
        let key = text(p, "name")?;
        ensure!(
            !self.webview || world.is_empty(),
            "Web Inspector cannot create an isolated recording world"
        );
        if world == WORLD && !self.firefox {
            let target = self.page(sid, |page| Ok(page.target.clone()))?;
            self.webkit_world(Scope::Renderer(sid, &target), world)
                .await?;
            return self.page(sid, |page| {
                page.scripts.bindings.insert(key.into(), world.into());
                Ok(json!({}))
            });
        }
        let fresh = self.page(sid, |page| Ok(!page.scripts.channels.contains_key(world)))?;
        if fresh {
            let name = format!("__ch_pipe_{}", Uuid::new_v4().simple());
            if self.firefox {
                self.render(
                    sid,
                    "Page.addBinding",
                    json!({"worldName":world,"name":name,"script":""}),
                )
                .await?;
            } else {
                ensure!(
                    world.is_empty(),
                    "WebKit native bindings only exist in the main world"
                );
                if !self.webview {
                    self.render(sid, "Runtime.addBinding", json!({"name":name}))
                        .await?;
                }
            }
            self.page(sid, |page| {
                page.scripts.channels.insert(world.into(), name);
                Ok(())
            })?;
        }
        self.page(sid, |page| {
            page.scripts.bindings.insert(key.into(), world.into());
            Ok(json!({}))
        })
    }

    pub(super) async fn run_current(&self, sid: &str, world: &str, source: &str) -> Result<()> {
        let (prefix, ids) = self.page(sid, |page| {
            Ok((
                page.scripts.prelude(world, self.webview),
                page.worlds
                    .iter()
                    .filter(|(_, w)| w.name == world)
                    .map(|(id, _)| *id)
                    .collect::<Vec<_>>(),
            ))
        })?;
        for id in ids {
            if !self.firefox && world == WORLD {
                let keys = self.page(sid, |page| {
                    Ok(page
                        .scripts
                        .recorders()
                        .filter(|(_, script)| *script == source)
                        .map(|(key, _)| key.to_owned())
                        .collect::<Vec<_>>())
                })?;
                for key in keys {
                    self.start_recorder(sid, id, &key).await?;
                }
                continue;
            }
            let params = json!({"contextId":id,"returnByValue":true,"expression":format!("{prefix}{source}\n;void 0")});
            let result = self.evaluate(sid, "Runtime.evaluate", &params).await;
            if self.page(sid, |page| Ok(page.worlds.contains_key(&id)))? {
                super::super::value(result?)?;
                if self.webview {
                    self.state(|s| {
                        if let Some(page) = s.pages.get(sid)
                            && let Some(key) = page.scripts.main_channel()
                            && page.worlds.contains_key(&id)
                        {
                            s.events.push_back(super::events::event(
                                sid,
                                "Inspector.readBinding",
                                json!({"world":id,"key":key}),
                            ));
                        }
                    })
                }
            }
        }
        Ok(())
    }

    pub(super) async fn script(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        // Replacing the whole list is a read/modify/write transaction.
        // A concurrent removal must not restore a retired registration.
        let updating = self.page(sid, |page| Ok(page.scripts.updating.clone()))?;
        let _guard = updating.lock().await;
        match method {
            "Inspector.positionUnavailable"
            | "Browser.grantPermissions"
            | "Browser.resetPermissions" => {
                if method != "Inspector.positionUnavailable" {
                    let native = if method == "Browser.grantPermissions" {
                        "Emulation.grantPermissions"
                    } else {
                        "Emulation.resetPermissions"
                    };
                    self.proxy(sid, native, p.clone()).await?;
                }
                let source = self.page(sid, |page| {
                    let scripts = &mut page.scripts;
                    match method {
                        "Browser.resetPermissions" => {
                            if scripts.geolocation.is_empty() {
                                return Ok(None);
                            }
                            scripts.geolocation.clear();
                        }
                        "Browser.grantPermissions" => {
                            let origin = text(p, "origin")?;
                            let enabled = p["permissions"]
                                .as_array()
                                .is_some_and(|names| names.iter().any(|n| n == "geolocation"));
                            if scripts.geolocation.insert(origin.to_owned(), enabled)
                                == Some(enabled)
                            {
                                return Ok(None);
                            }
                        }
                        _ => scripts.position_unavailable = p["enabled"] == true,
                    }
                    Ok(Some(scripts.location_guard()))
                })?;
                if let Some(source) = source {
                    self.refresh_scripts(sid).await?;
                    self.run_current(sid, "", &source).await?;
                }
                return Ok(json!({}));
            }
            "Runtime.addBinding" => {
                let result = self.binding(sid, p).await?;
                // Evaluation callbacks have no bootstrap registration.
                // Supply the transport alone to present and future frames.
                if p["document"] == true {
                    self.refresh_scripts(sid).await?;
                    self.run_current(sid, "", "").await?;
                }
                return Ok(result);
            }
            "Inspector.retireScripts"
            | "Runtime.removeBinding"
            | "Page.removeScriptToEvaluateOnNewDocument" => {
                let items = p
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(p));
                let close = self.page(sid, |page| {
                    for item in items {
                        if let Some(key) = item["name"].as_str() {
                            page.scripts.bindings.remove(key);
                            page.scripts.readers.retain(|(_, name), _| name != key);
                        } else {
                            let id = text(item, "identifier")?.parse::<u64>()?;
                            page.scripts.retire(id);
                        }
                    }
                    // Discard the entire transport with the final name.
                    // A late batch cannot reach a new registration,
                    // including one with the same public function name.
                    if self.webview
                        && page.scripts.bindings.is_empty()
                        && let Some(key) = page.scripts.channels.remove("")
                    {
                        page.scripts.readers.retain(|(_, name), _| *name != key);
                        return Ok(Some(key));
                    }
                    Ok(None)
                })?;
                if let Some(key) = close {
                    let _ = self
                        .run_current(sid, "", &format!("globalThis[{}]?.close?.()", json!(key)))
                        .await;
                }
            }
            _ => {
                let world = p["worldName"].as_str().unwrap_or_default();
                let source = text(p, "source")?;
                let id = self.page(sid, |page| {
                    let list = &mut page.scripts;
                    list.next = list
                        .next
                        .checked_add(1)
                        .context("script identifiers exhausted")?;
                    if let Some(key) = p["recordingKey"].as_str() {
                        ensure!(
                            world == WORLD && list.bindings.get(key).is_some_and(|w| w == WORLD),
                            "recording binding is no longer active"
                        );
                        list.recorders.insert(list.next, key.to_owned());
                    }
                    list.entries
                        .insert(list.next, (world.into(), source.into()));
                    Ok(list.next)
                })?;
                let result = async {
                    self.refresh_scripts(sid).await?;
                    if p["runImmediately"] == true {
                        self.run_current(sid, world, source).await?
                    }
                    Ok(json!({"identifier":id.to_string()}))
                }
                .await;
                if result.is_err() {
                    let _ = self.page(sid, |page| {
                        page.scripts.retire(id);
                        Ok(())
                    });
                    let _ = self.refresh_scripts(sid).await;
                }
                return result;
            }
        }
        self.refresh_scripts(sid).await?;
        Ok(json!({}))
    }
}

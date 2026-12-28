//! WebKit does not install native bindings in user worlds. Waiting on a
//! promise there keeps trusted input private and does not run a polling
//! timer. A world or registration retiring drops its sender, cancelling
//! that exact wait even if the old renderer never answers. Page-only
//! inspectors also use this wait for main-world bindings. The two
//! sources have distinct registration and delivery checks.
use super::super::record::WORLD;
use super::{Client, Scope, text};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::sync::oneshot;

impl Client {
    pub(super) async fn queue_event(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let id = p["world"].as_i64().context("missing reader world")?;
        let key = text(p, "key")?;
        let result = if method == "Inspector.startRecorder" {
            // A world can be announced while the initial installation
            // walks existing frames. Serialize those two paths with
            // removal, but never hold this guard while awaiting input.
            let Ok(lock) = self.page(sid, |page| Ok(page.scripts.updating.clone())) else {
                return Ok(json!({}));
            };
            let _guard = lock.lock().await;
            if !self
                .page(sid, |page| Ok(page.scripts.active(key)))
                .unwrap_or(false)
            {
                return Ok(json!({}));
            }
            self.start_recorder(sid, id, key).await
        } else {
            self.read_queue(sid, id, key).await
        };
        if self.webview {
            // Navigation and disposal drop the owning world or channel.
            // Only a failure for a still-live channel should surface.
            if result.is_err()
                && self
                    .page(sid, |page| {
                        Ok(page.worlds.contains_key(&id)
                            && page.scripts.main_channel() == Some(key))
                    })
                    .unwrap_or(false)
            {
                result?;
            }
            return Ok(json!({}));
        }
        if result.is_err() {
            // Navigation also cancels a wait. Only a gap in a live
            // recording should truncate the exported steps.
            let raw = self.state(|s| {
                let page = s.pages.get_mut(sid)?;
                let world = page.worlds.get(&id)?;
                if !page.scripts.active(key) {
                    return None;
                }
                page.scripts.readers.remove(&(id, key.into()));
                s.events
                    .push_back(json!({"method":"Runtime.bindingCalled","sessionId":sid,
                    "params":{"name":key,"executionContextId":id,"overflow":true}}));
                Some(world.raw.clone())
            });
            if let Some(raw) = raw {
                let expression = format!("globalThis[{}]?.close()", json!(key));
                let _ = self
                    .render(
                        sid,
                        "Runtime.evaluate",
                        json!({"contextId":raw,"expression":expression}),
                    )
                    .await;
            }
        }
        Ok(json!({}))
    }

    pub(super) async fn flush_recording(&self, sid: &str, key: &str) -> Result<Value> {
        let worlds = self.page(sid, |page| {
            Ok(page
                .worlds
                .iter()
                .filter_map(|(&id, world)| (world.name == WORLD).then_some(id))
                .collect::<Vec<_>>())
        })?;
        for id in worlds {
            let params = json!({"contextId":id,"expression":format!("globalThis[{}]?.flush()",json!(key)),
                    "awaitPromise":true,"returnByValue":true});
            let result = self.evaluate(sid, "Runtime.evaluate", &params).await;
            if self.page(sid, |page| Ok(page.worlds.contains_key(&id)))? {
                super::super::value(result?)?;
            }
        }
        Ok(json!({}))
    }

    pub(super) async fn start_recorder(&self, sid: &str, id: i64, key: &str) -> Result<()> {
        let setup = self.page(sid, |page| {
            if page.scripts.readers.contains_key(&(id, key.into())) {
                return Ok(None);
            }
            let Some(world) = page.worlds.get(&id).filter(|w| w.name == WORLD) else {
                return Ok(None);
            };
            let Some((key, source)) = page.scripts.recorders().find(|(name, _)| *name == key)
            else {
                return Ok(None);
            };
            let expr = format!(
                "({})({});\n{source}\n;void 0",
                include_str!("recorder.js"),
                json!(key)
            );
            Ok(Some((world.raw.clone(), expr, key.to_owned())))
        })?;
        let Some((raw, expr, key)) = setup else {
            return Ok(());
        };
        let reply = self
            .render(
                sid,
                "Runtime.evaluate",
                json!({"expression":expr,"contextId":raw,"returnByValue":true}),
            )
            .await?;
        if reply["wasThrown"] == true {
            anyhow::bail!(
                "could not install recording listener: {}",
                reply["result"]["description"]
            )
        }
        self.state(|s| {
            s.events.push_back(json!({
                "method":"Inspector.readRecording","sessionId":sid,"params":{"world":id,"key":key}
            }));
        });
        Ok(())
    }

    async fn read_queue(&self, sid: &str, id: i64, key: &str) -> Result<()> {
        let (tx, stop) = oneshot::channel();
        let Some((raw, target)) = self.page(sid, |page| {
            let active = if self.webview {
                page.scripts.main_channel() == Some(key)
            } else {
                page.scripts.active(key)
            };
            if !active || page.scripts.readers.contains_key(&(id, key.into())) {
                return Ok(None);
            }
            let name = if self.webview { "" } else { WORLD };
            let Some(world) = page.worlds.get(&id).filter(|w| w.name == name) else {
                return Ok(None);
            };
            page.scripts.readers.insert((id, key.into()), tx);
            Ok(Some((world.raw.clone(), page.target.clone())))
        })?
        else {
            return Ok(());
        };
        let scope = Scope::Renderer(sid, &target);
        let prefix = if self.webview {
            super::scripts::Scripts::view_prelude(key)
        } else {
            String::new()
        };
        let data = self
            .send(
                scope,
                "Runtime.evaluate",
                json!({
                    "contextId":raw,"expression":format!("{prefix}globalThis[{}].read()",json!(key))
                }),
            )
            .await?;
        let object = text(&data["result"], "objectId")?;
        let result = self
            .request(
                scope,
                "Runtime.awaitPromise",
                json!({"promiseObjectId":object,"returnByValue":true}),
                Some(stop),
            )
            .await;
        // Queue the batch before releasing the Promise. A later navigation
        // may retire the document while the release acknowledgement is in flight.
        let sent = self.state(|s| -> Result<()> {
            let Some(page) = s.pages.get_mut(sid) else { return Ok(()) };
            if page.scripts.readers.remove(&(id,key.into())).is_none() {
                return Ok(());
            }
            let data = result?;
            let batch = data["result"]["value"].as_array().context("invalid binding batch")?;
            if self.webview {
                if page.scripts.main_channel()!=Some(key) {return Ok(())}
                anyhow::ensure!(!batch.is_empty() && batch.len()<=64,"invalid Web Inspector binding count");
                for item in batch {
                    let Some((name,payload))=item.as_str().and_then(|s|page.scripts.delivery("",key,s)) else { continue };
                    let params=json!({"executionContextId":id,"name":name,"payload":payload});
                    s.events.push_back(super::events::event(sid,"Runtime.bindingCalled",params));
                }
            }else{
                if !page.scripts.active(key) {return Ok(())}
                for payload in batch {
                    let params = json!({"executionContextId":id,"name":key,"payload":payload,"overflow":payload.is_null()});
                    s.events.push_back(super::events::event(sid,"Runtime.bindingCalled",params));
                }
            }
            let method=if self.webview {"Inspector.readBinding"}else{"Inspector.readRecording"};
            s.events.push_back(super::events::event(sid,method,json!({"world":id,"key":key})));
            Ok(())
        });
        let _ = self.release(sid, &raw, object).await;
        sent
    }
}

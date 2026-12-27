//! WebKit does not install native bindings in user worlds. Waiting on a
//! promise there keeps trusted input private and does not run a polling
//! timer. A world or registration retiring drops its sender, cancelling
//! that exact wait even if the old renderer never answers.
use super::super::record::WORLD;
use super::{Client, Scope, text};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::sync::oneshot;

impl Client {
    pub(super) async fn recorder_event(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let id = p["world"].as_i64().context("missing recorder world")?;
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
            self.start_recorder(sid, id).await
        } else {
            self.read_recording(sid, id, key).await
        };
        if result.is_err() {
            // Navigation also cancels a wait. Only a gap in a live
            // recording should truncate the exported steps.
            let raw = self.state(|s| {
                let page = s.pages.get_mut(sid)?;
                let world = page.worlds.get(&id)?;
                if !page.scripts.active(key) {
                    return None;
                }
                page.scripts.readers.remove(&id);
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

    pub(super) async fn flush_recording(&self, sid: &str) -> Result<Value> {
        let setup = self.page(sid, |page| {
            let Some((key, _)) = page.scripts.recorder() else {
                return Ok(None);
            };
            let worlds = page
                .worlds
                .iter()
                .filter_map(|(&id, world)| (world.name == WORLD).then_some(id))
                .collect::<Vec<_>>();
            Ok(Some((key.to_owned(), worlds)))
        })?;
        if let Some((key, worlds)) = setup {
            for id in worlds {
                let params = json!({"contextId":id,"expression":format!("globalThis[{}]?.flush()",json!(key)),
                    "awaitPromise":true,"returnByValue":true});
                let result = self.evaluate(sid, "Runtime.evaluate", &params).await;
                if self.page(sid, |page| Ok(page.worlds.contains_key(&id)))? {
                    super::super::value(result?)?;
                }
            }
        }
        Ok(json!({}))
    }

    pub(super) async fn start_recorder(&self, sid: &str, id: i64) -> Result<()> {
        let setup = self.page(sid, |page| {
            if page.scripts.readers.contains_key(&id) {
                return Ok(None);
            }
            let Some(world) = page.worlds.get(&id).filter(|w| w.name == WORLD) else {
                return Ok(None);
            };
            let Some((key, source)) = page.scripts.recorder() else {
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

    async fn read_recording(&self, sid: &str, id: i64, key: &str) -> Result<()> {
        let (tx, stop) = oneshot::channel();
        let Some((raw, target)) = self.page(sid, |page| {
            if !page.scripts.active(key) || page.scripts.readers.contains_key(&id) {
                return Ok(None);
            }
            let Some(world) = page.worlds.get(&id).filter(|w| w.name == WORLD) else {
                return Ok(None);
            };
            page.scripts.readers.insert(id, tx);
            Ok(Some((world.raw.clone(), page.target.clone())))
        })?
        else {
            return Ok(());
        };
        let scope = Scope::Renderer(sid, &target);
        let data = self
            .send(
                scope,
                "Runtime.evaluate",
                json!({
                    "contextId":raw,"expression":format!("globalThis[{}].read()",json!(key))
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
            if !page.scripts.active(key) || page.scripts.readers.remove(&id).is_none() {
                return Ok(());
            }
            let data = result?;
            let batch = data["result"]["value"].as_array().context("missing recorded inputs")?;
            for payload in batch {
                let params = json!({"executionContextId":id,"name":key,"payload":payload,"overflow":payload.is_null()});
                s.events.push_back(json!({"method":"Runtime.bindingCalled","sessionId":sid,"params":params}));
            }
            s.events.push_back(json!({
                "method":"Inspector.readRecording","sessionId":sid,"params":{"world":id,"key":key}
            }));
            Ok(())
        });
        let _ = self.release(sid, &raw, object).await;
        sent
    }
}

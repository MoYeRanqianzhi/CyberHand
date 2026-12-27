//! Install a short-lived listener in each isolated frame world. The
//! renderer sleeps until input arrives. A second picker in the same
//! context revokes the previous one without disturbing other contexts,
//! ongoing recorders or pages controlled by another browser instance.
use super::{
    Locator, NormalizedLocator, Page,
    events::{Effect, State, Target},
    value,
    wire::Wire,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio::sync::oneshot;
use uuid::Uuid;

const PICK: &str = concat!(
    "function(identifier,attribute){const query=",
    include_str!("selectors.js"),
    "\nconst normalize=query([],'normalizer',{attribute});\n",
    include_str!("locator_text.js"),
    "\n",
    include_str!("picker.js"),
    "\n}"
);
const CANCELLED: &str = "Locator picking was cancelled";
const CLOSED: &str = "Target page, context or browser has been closed";

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Document {
    session: String,
    frame: String,
    world: i64,
}

impl Document {
    fn worlds<'a>(s: &State, t: &'a Target) -> &'a HashMap<String, i64> {
        if s.engine.inspector() {
            &t.utility_worlds
        } else {
            &t.worlds
        }
    }
    fn alive(&self, s: &State) -> bool {
        s.find(&self.session)
            .and_then(|t| Self::worlds(s, t).get(&self.frame))
            == Some(&self.world)
    }
}

// The operation can be suspended while another script command runs.
// Teardown belongs to the native context so cancellation removes the
// overlay immediately, even before the suspended command is resumed.
pub(super) struct Picker {
    id: Uuid,
    run: Option<Uuid>,
    top: String,
    revoke: oneshot::Sender<()>,
    cleanup: BTreeMap<Document, Effect>,
}
impl Picker {
    fn stop(self, wire: &Wire) {
        let _ = self.revoke.send(());
        wire.release_all(self.cleanup.into_values().collect())
    }
}

#[derive(Clone)]
struct Listener {
    wire: Wire,
    context: String,
    id: Uuid,
}
struct Guard<'a>(&'a Listener);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.stop()
    }
}

impl Listener {
    fn stop(&self) {
        let retired = self.wire.state(|s| {
            if s.pickers.get(&self.context)?.id == self.id {
                s.pickers.remove(&self.context)
            } else {
                None
            }
        });
        if let Some(picker) = retired {
            picker.stop(&self.wire)
        }
    }
    async fn watch(&self, doc: &Document, attribute: &str) -> Result<Value> {
        let world = if self.wire.state(|s| s.engine.inspector()) {
            doc.world
        } else {
            let world = self
                .wire
                .call(
                    &doc.session,
                    "Page.createIsolatedWorld",
                    json!({"frameId":doc.frame,"worldName":"CyberHand"}),
                )
                .await?;
            world["executionContextId"]
                .as_i64()
                .context("no isolated picker world")?
        };
        let key = format!("__ch_pick_{}", self.id.simple());
        let cleanup = (
            doc.session.clone(),
            "Runtime.callFunctionOn",
            json!({
                "executionContextId":world,"functionDeclaration":"function(key){globalThis[key]?.()}",
                "arguments":[{"value":key}],"returnByValue":true
            }),
        );
        let params = json!({"executionContextId":world,"functionDeclaration":PICK,
            "arguments":[{"value":key},{"value":attribute}],"awaitPromise":true,"returnByValue":true});
        let reply = self
            .wire
            .listen(&doc.session, params, |s| {
                ensure!(doc.alive(s), "frame document changed");
                // Reserve response slots for normal page operations even
                // when several independent contexts are picking at once.
                ensure!(
                    s.pickers.values().map(|p| p.cleanup.len()).sum::<usize>() < 96,
                    "too many picker frames"
                );
                let picker = s
                    .pickers
                    .get_mut(&self.context)
                    .filter(|p| p.id == self.id)
                    .context(CANCELLED)?;
                picker.cleanup.insert(doc.clone(), cleanup);
                Ok(())
            })
            .await?;
        let steps = value(reply)?;
        // Null means the world was retired by the page or inspector.
        // Escape has its own marker and must complete immediately.
        ensure!(!steps.is_null(), "picker document was retired");
        Ok(steps)
    }
    async fn follow(&self, top: &str, attribute: &str) -> Result<(String, Locator)> {
        let mut watched = BTreeSet::new();
        let mut waits = FuturesUnordered::new();
        loop {
            let changes = self.wire.wait(|s| {
                s.find(top)?;
                let docs = s
                    .targets
                    .iter()
                    .filter(|t| {
                        matches!(t.info.kind.as_str(), "page" | "iframe") && s.under(t, top)
                    })
                    .flat_map(|t| {
                        Document::worlds(s, t)
                            .iter()
                            .map(|(frame, &world)| Document {
                                session: t.session.clone(),
                                frame: frame.clone(),
                                world,
                            })
                    })
                    .collect::<BTreeSet<_>>();
                (docs != watched).then_some(docs)
            });
            tokio::select! {
                biased;
                result=waits.next(),if !waits.is_empty()=>{
                    let (doc, result): (Document, Result<Value>) = result.expect("nonempty set");
                    if !self.wire.state(|s|doc.alive(s)){continue}
                    let steps=result?;
                    ensure!(steps!=false,CANCELLED);
                    return Ok((doc.frame,Locator::from_value(&steps)?))
                }
                changed=changes=>{
                    let docs=changed?;
                    ensure!(docs.len()<=96,"too many picker frames");
                    self.wire.state(|s|{
                        if let Some(current)=s.pickers.get_mut(&self.context).filter(|p|p.id==self.id){
                            current.cleanup.retain(|doc,_|docs.contains(doc))
                        }
                    });
                    for doc in docs.difference(&watched).cloned(){
                        waits.push(async move{
                            // A destroyed world may never answer the pending
                            // promise. Retire that wait at the frame boundary.
                            let result=tokio::select!{
                                r=self.watch(&doc,attribute)=>{
                                    // A renderer may reject the pending promise
                                    // before announcing the retired world. Give
                                    // the event a chance to arrive without
                                    // blocking other documents or matching
                                    // arbitrary engine-specific error strings.
                                    if r.is_err(){
                                        let retired=self.wire.wait(|s|(!doc.alive(s)).then_some(()));
                                        let _=tokio::time::timeout(std::time::Duration::from_secs(1),retired).await;
                                    }
                                    r
                                },
                                _=self.wire.wait(|s|(!doc.alive(s)).then_some(()))=>Err(anyhow::anyhow!("frame document changed"))
                            };
                            (doc,result)
                        })
                    }
                    watched=docs;
                }
            }
        }
    }
}

impl Page<'_> {
    /// Wait for a trusted click and return an independently reusable
    /// locator. Dropping this future or pressing Escape cancels the pick.
    pub async fn pick_locator(&self, attribute: &str) -> Result<NormalizedLocator> {
        let context = self.context_id()?;
        let wire = &self.browser.wire;
        let id = Uuid::new_v4();
        let (revoke, revoked) = oneshot::channel();
        let picker = Picker {
            id,
            run: self.run,
            top: self.top.clone(),
            revoke,
            cleanup: Default::default(),
        };
        let old = wire.state(|s| -> Result<_> {
            ensure!(
                s.pickers.get(&context).is_none_or(|p| p.run == self.run),
                "another run is selecting an element"
            );
            Ok(s.pickers.insert(context.clone(), picker))
        })?;
        let listener = Listener {
            wire: wire.clone(),
            context,
            id,
        };
        let guard = Guard(&listener);
        if let Some(old) = old {
            old.stop(wire)
        }
        // While the interpreter is waiting on navigation or a locator
        // in a new frame it cannot resume this operation. Keep only the
        // input listeners running. The outer guard revokes them even if
        // the original command future is dropped between continuations.
        let active = listener.clone();
        let top = self.top.clone();
        let attribute_name = attribute.to_owned();
        let (frame, target) = tokio::spawn(async move {
            let _guard = Guard(&active);
            tokio::select! {
                biased;
                _=revoked=>bail!(CANCELLED),
                _=active.wire.wait(|s|s.find(&top).is_none().then_some(()))=>bail!(CLOSED),
                result=active.follow(&top,&attribute_name)=>result,
            }
        })
        .await??;
        drop(guard);
        self.frame_by_id(&frame)
            .await?
            .portable_locator(target, attribute)
            .await
    }

    /// Cancel this page's pick only. Cancellation is idempotent and
    /// cannot affect a newer pick on a different page.
    pub fn cancel_pick_locator(&self) -> Result<()> {
        let context = self.context_id()?;
        let wire = &self.browser.wire;
        let previous = wire.state(|s| {
            let picker = s.pickers.get(&context)?;
            (picker.top == self.top && picker.run == self.run)
                .then(|| s.pickers.remove(&context).unwrap())
        });
        if let Some(old) = previous {
            old.stop(wire)
        }
        Ok(())
    }
}

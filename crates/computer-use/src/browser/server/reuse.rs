//! A reusable context belongs to a single channel. Each checkout gets
//! fresh wire identities and a new document. The private browser storage
//! partition can survive only after all its previous effects are removed.
use super::channel::Channel;
use crate::browser::{Engine, actions::text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

pub(super) struct Reusable {
    // If reset was unsafe, preserve only the expected initial tab for
    // the next compatible checkout. Never reopen the old partition.
    name: Option<String>,
    key: Value,
    // Disconnection retires the public capabilities immediately. Keep
    // only whether the next checkout should expose an initial blank tab.
    parked: Option<bool>,
}

fn key(params: &Value) -> Value {
    let mut value = params.clone();
    let map = value.as_object_mut().unwrap();
    for field in [
        "timeout",
        "colorScheme",
        "forcedColors",
        "reducedMotion",
        "contrast",
        "screen",
        "userAgent",
        "viewport",
        "testIdAttributeName",
    ] {
        map.remove(field);
    }
    map.retain(|name, v| match name.as_str() {
        "selectorEngines" => v.as_array().is_none_or(|a| !a.is_empty()),
        "javaScriptEnabled" => v != true,
        "noDefaultViewport" | "offline" | "hasTouch" | "bypassCSP" | "isMobile"
        | "ignoreHTTPSErrors" | "strictSelectors" | "locateOnlyVisible" => v != false,
        "acceptDownloads" => v != "accept",
        "serviceWorkers" => v != "allow",
        "locale" => v != "en-US",
        _ => true,
    });
    value
}

impl Channel {
    pub(super) fn reusable_name(&self) -> Option<&str> {
        self.reusable.as_ref()?.name.as_deref()
    }

    // Discarding a partition is preferable to reusing one with stale
    // storage. The native identifier is never reassigned to another
    // connection, including while waiting for a close acknowledgement.
    async fn discard_reusable(&mut self, name: &str) -> Result<()> {
        self.reusable.as_mut().unwrap().name = None;
        Box::pin(self.browser.close_context(name)).await?;
        self.private.remove(name);
        Ok(())
    }

    pub(super) async fn disconnect_reusable(&mut self, notify: bool) -> Result<()> {
        let Some(slot) = self.reusable.as_ref().filter(|r| r.parked.is_none()) else {
            return Ok(());
        };
        let name = slot.name.clone().context("missing active partition")?;
        ensure!(self.private.contains(&name), "expected a private context");
        let guid = self.context(&name)?;
        if notify {
            self.close_pages(&name);
            self.emit(&guid, "close", json!({}));
        }
        self.dispose(&guid);
        let context = self.browser.context_id(Some(&name))?;
        let tabs = self
            .browser
            .tabs()
            .into_iter()
            .filter(|t| t.context == context)
            .map(|t| t.id)
            .collect::<Vec<_>>();
        let has_page = !tabs.is_empty();
        self.reusable.as_mut().unwrap().parked = Some(has_page);
        if self
            .reusable
            .as_ref()
            .is_some_and(|r| r.key.get("recordVideo").is_some())
        {
            return self.discard_reusable(&name).await;
        }
        let clean = timeout(
            Duration::from_secs(15),
            Box::pin(self.clean_partition(&name, &context, tabs)),
        )
        .await;
        if !matches!(clean, Ok(Ok(()))) {
            return self.discard_reusable(&name).await;
        }
        Ok(())
    }

    async fn clean_partition(
        &mut self,
        name: &str,
        context: &str,
        tabs: Vec<String>,
    ) -> Result<()> {
        let engine = self.browser.engine();
        let opts = json!({"context":name,"contextWide":true});
        if engine.inspector() {
            // WebKit changes the network session via a page proxy. Set
            // it online before closing that proxy. If the last page
            // already closed, the storage document inherits this reset.
            let mut options = opts.clone();
            options["state"] = json!("online");
            self.browser
                .configure("", "network-state-set", &options)
                .await?;
        }
        // Closing the old tabs also clears history, page overrides,
        // session storage, listeners, pending JS and renderer handles.
        for id in tabs {
            if let Ok(page) = self.browser.page(Some(&id)) {
                page.release_input();
                Box::pin(self.browser.close_page(&id)).await?;
            }
        }
        let wire = self.browser.wire.clone();
        let effects = wire.state(|s| -> Result<_> {
            // A Chromium component extension can run a background
            // worker in every partition, even one with no web content.
            // Web workers and newly opened tabs must still veto reuse.
            ensure!(
                !s.targets.iter().any(|t| t.info.context == context
                    && !t.storage_document
                    && match t.info.kind.as_str() {
                        "page" | "shared_worker" => true,
                        "service_worker" => !t.info.url.starts_with("chrome-extension://"),
                        _ => false,
                    }),
                "new page during reset"
            );
            ensure!(!s.owns_downloads(context), "partition owns downloads");
            ensure!(!s.traces.contains_key(context), "partition owns traces");
            let scripts = s
                .scripts
                .iter()
                .filter(|r| r.context == context)
                .map(|r| r.id)
                .collect::<Vec<_>>();
            let remove = scripts
                .into_iter()
                .flat_map(|id| s.remove_script(id))
                .collect::<Vec<_>>();
            let defaults = s.defaults.entry(context.to_string()).or_default();
            ensure!(
                !defaults.partitioned_storage,
                "unindexed partitioned storage"
            );
            let proxy = defaults.routes.proxy.clone();
            defaults.routes = Default::default();
            defaults.routes.proxy = proxy;
            defaults.http = None;
            Ok(remove)
        })?;
        for (session, method, params) in effects {
            if session.is_empty() {
                wire.call(&session, method, params).await?;
            }
        }
        Box::pin(self.browser.permissions("", "clear-permissions", &opts)).await?;
        if engine == Engine::Firefox {
            // These overrides are native context settings in Juggler.
            // Most Chromium overrides disappear with the last target.
            let mut options = opts.clone();
            options["userAgent"] = json!(self.browser.user_agent());
            self.browser
                .configure("", "set-user-agent", &options)
                .await?;
        }
        if engine.inspector() {
            self.browser
                .configure("", "clear-geolocation", &opts)
                .await?;
        }
        Box::pin(self.browser.reset_storage(name)).await?;
        wire.state(|s| {
            let proxy = s.defaults.remove(context).and_then(|d| d.routes.proxy);
            if proxy.is_some() {
                s.defaults.entry(context.into()).or_default().routes.proxy = proxy;
            }
            s.forget_downloads(context);
            s.hars.forget(context);
        });
        Ok(())
    }

    pub(super) async fn checkout(&mut self, parent: &str, params: &Value) -> Result<Value> {
        let settings = key(params);
        self.disconnect_reusable(true).await?;
        if let Some(slot) = &self.reusable
            && slot.key != settings
        {
            if let Some(name) = slot.name.clone() {
                self.discard_reusable(&name).await?;
            }
            self.reusable = None;
        }
        let restore_tab = self
            .reusable
            .as_ref()
            .is_some_and(|slot| slot.parked == Some(true));
        let existing = self.reusable_name().map(String::from);
        let result = Box::pin(self.new_context(parent, params, existing, restore_tab)).await?;
        let guid = text(&result["context"], "guid")?;
        let ctx = self.objects.get(guid).context("reused context closed")?;
        self.reusable = Some(Reusable {
            name: Some(ctx.scope.context.clone()),
            key: settings,
            parked: None,
        });
        Ok(result)
    }
}

//! A driver's host chooses the device set. Enumeration cannot widen it,
//! and repeated calls retain the live channel for a given attachment.
use super::{Children, ResultObject, Task, publish, reference};
use crate::browser::{
    android::{AndroidDevice, AndroidOptions, AndroidWebView},
    server::android,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

pub(super) struct Devices {
    grants: Vec<AndroidOptions>,
    published: HashMap<usize, (Weak<AndroidDevice>, String)>,
}
pub(super) type Found = Vec<(usize, Arc<AndroidDevice>, Vec<AndroidWebView>)>;

impl Devices {
    pub fn new(grants: Vec<AndroidOptions>) -> Result<Self> {
        ensure!(grants.len() <= 16, "expected at most 16 Android grants");
        let mut seen = HashSet::new();
        for grant in &grants {
            ensure!(
                seen.insert((grant.address()?, &grant.serial)),
                "duplicate Android grant"
            );
        }
        Ok(Self {
            grants,
            published: HashMap::new(),
        })
    }

    fn current(&self, index: usize) -> Option<Arc<AndroidDevice>> {
        self.published
            .get(&index)?
            .0
            .upgrade()
            .filter(|d| !d.is_closed())
    }

    pub fn find(&self, params: &Value) -> Result<Task> {
        let mut selected = Vec::new();
        for (index, grant) in self.grants.iter().enumerate() {
            let address = grant.address()?;
            if params.get("host").is_some_and(|host| {
                host != &address.ip().to_string()
                    && !(host == "localhost" && address.ip().is_loopback())
            }) || params
                .get("port")
                .is_some_and(|port| port != address.port())
            {
                continue;
            }
            selected.push((index, grant.clone(), self.current(index)));
        }
        Ok(Box::pin(async move {
            let mut found = vec![];
            for (index, grant, live) in selected {
                if let Some(device) = live {
                    found.push((index, device, vec![]));
                } else if let Some(device) = AndroidDevice::find(grant).await? {
                    let views = device.web_views().await?;
                    found.push((index, Arc::new(device), views));
                }
            }
            Ok(ResultObject::Devices(found))
        }))
    }

    pub fn publish(
        &mut self,
        found: Found,
        parent: &str,
        children: &mut Children,
        out: &mut Vec<Value>,
    ) -> Value {
        let mut devices = vec![];
        for (index, device, live) in found {
            if device.is_closed() {
                continue;
            }
            // Two enumerations may finish together. Never expose two
            // independent device owners for the same active serial.
            if self.current(index).is_some() {
                devices.push(reference(&self.published[&index].1));
                continue;
            }
            let guid = publish(
                out,
                parent,
                "AndroidDevice",
                json!({"serial":device.serial(),"model":device.model()}),
            );
            let mut views = android::Views::new();
            android::update(&mut views, live, &guid, out);
            self.published
                .insert(index, (Arc::downgrade(&device), guid.clone()));
            let relay = children.relay();
            children.objects.insert(guid.clone(), relay.key);
            children.roots.insert(relay.key, guid.clone());
            devices.push(reference(&guid));
            children.start(
                relay.key,
                android::device_channel(device, relay, guid, views, Vec::new(), true),
            );
        }
        json!({"devices":devices})
    }
}

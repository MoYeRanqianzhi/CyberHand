//! Virtual WebAuthn fixtures belong to an isolated browser context. Chromium
//! hosts an authenticator on a page target, so each attached page receives
//! a replica. The browser handles the entire WebAuthn ceremony. Only data
//! from authenticators we created may enter this in-memory test store.
use super::{
    Browser,
    actions::text,
    events::{Effect, State, Target},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL},
};
use p256::{
    SecretKey,
    elliptic_curve::Generate,
    pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// A synthetic test fixture. Both keys are base64url encoded DER, with
/// PKCS#8 for the private key and SPKI for the public key. Avoid logging
/// fixtures or committing storage files that contain them.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VirtualCredential {
    pub id: String,
    pub rp_id: String,
    pub user_handle: String,
    pub private_key: String,
    pub public_key: String,
    #[serde(default)]
    pub sign_count: u32,
}

/// Supply both keys, an ID and a user handle to reuse an existing test
/// fixture. Otherwise generate a fresh pair with the system RNG.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CredentialOptions {
    pub id: Option<String>,
    pub user_handle: Option<String>,
    pub private_key: Option<String>,
    pub public_key: Option<String>,
    pub sign_count: u32,
}

const LIMIT: usize = 128;

fn random_id() -> Result<String> {
    Ok(URL.encode(
        <[u8; 16]>::try_generate().map_err(|_| anyhow::anyhow!("system randomness unavailable"))?,
    ))
}

fn public_key(secret: &SecretKey) -> Result<String> {
    Ok(URL.encode(
        secret
            .public_key()
            .to_public_key_der()
            .map_err(|_| anyhow::anyhow!("invalid test public key"))?
            .as_bytes(),
    ))
}

fn secret_key(data: &str) -> Result<SecretKey> {
    ensure!(data.len() <= 1024, "invalid test key length");
    SecretKey::from_pkcs8_der(&URL.decode(data).context("invalid base64url test key")?)
        .map_err(|_| anyhow::anyhow!("expected a P-256 PKCS#8 test key"))
}

impl VirtualCredential {
    fn create(rp_id: &str, options: CredentialOptions) -> Result<Self> {
        let (private_key, public_key) = match (options.private_key, options.public_key) {
            (None, None) => {
                let secret = SecretKey::try_generate()
                    .map_err(|_| anyhow::anyhow!("system randomness unavailable"))?;
                let pkcs8 = secret
                    .to_pkcs8_der()
                    .map_err(|_| anyhow::anyhow!("cannot encode test key"))?;
                (URL.encode(pkcs8.as_bytes()), public_key(&secret)?)
            }
            (Some(private), Some(public))
                if options.id.is_some() && options.user_handle.is_some() =>
            {
                ensure!(
                    public_key(&secret_key(&private)?)? == public,
                    "test key pair does not match"
                );
                (private, public)
            }
            _ => bail!("provide id, userHandle, privateKey and publicKey together"),
        };
        let item = Self {
            id: options.id.map(Ok).unwrap_or_else(random_id)?,
            rp_id: rp_id.into(),
            user_handle: options.user_handle.map(Ok).unwrap_or_else(random_id)?,
            private_key,
            public_key,
            sign_count: options.sign_count,
        };
        item.validate_fields()?;
        Ok(item)
    }

    fn validate_fields(&self) -> Result<()> {
        ensure!(
            self.rp_id.len() <= 253
                && !self.rp_id.is_empty()
                && self
                    .rp_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')),
            "expected a relying party host name"
        );
        for (value, max) in [(&self.id, 1023), (&self.user_handle, 64)] {
            ensure!(
                !value.is_empty() && value.len() <= max * 2 && URL.decode(value)?.len() <= max,
                "invalid virtual credential ID or user handle"
            );
        }
        Ok(())
    }

    // CDP binary fields use ordinary padded base64. Do not expose a
    // document-supplied field as an executable expression or host path.
    fn native(&self) -> Value {
        let binary = |s: &str| STANDARD.encode(URL.decode(s).expect("validated fixture"));
        json!({"credentialId":binary(&self.id),"isResidentCredential":true,"rpId":self.rp_id,
            "userHandle":binary(&self.user_handle),"privateKey":binary(&self.private_key),"signCount":self.sign_count})
    }

    fn registered(p: &Value) -> Result<Self> {
        let binary =
            |key: &str| -> Result<String> { Ok(URL.encode(STANDARD.decode(text(p, key)?)?)) };
        let private_key = binary("privateKey")?;
        let item = Self {
            id: binary("credentialId")?,
            rp_id: text(p, "rpId")?.into(),
            user_handle: binary("userHandle")?,
            public_key: public_key(&secret_key(&private_key)?)?,
            private_key,
            sign_count: serde_json::from_value(p["signCount"].clone())?,
        };
        item.validate_fields()?;
        Ok(item)
    }
}

type Entries = BTreeMap<String, Arc<VirtualCredential>>;

#[derive(Default)]
pub(super) struct Store {
    installed: bool,
    entries: Entries,
}

// The initial target is paused until the browser returns its native
// authenticator ID and acknowledges every fixture. A popup can appear
// while the script is blocked inside window.open(), so the transport
// reader drives this handshake independently of the script interpreter.
#[derive(Default)]
pub(super) struct Replica {
    id: Option<String>,
    sent: Entries,
    pending: usize,
    resume: bool,
    initializing: bool,
    failed: bool,
}

impl Target {
    fn sync_credentials(&mut self, store: &Store, effects: &mut Vec<Effect>) {
        if !store.installed || self.info.kind != "page" || self.storage_document {
            return;
        }
        let start = effects.len();
        let mut emit = |method, params| effects.push((self.session.clone(), method, params));
        if let Some(replica) = &mut self.authenticator {
            let Some(id) = &replica.id else { return };
            if replica.failed || replica.pending > 0 {
                return;
            }
            for (key, item) in &replica.sent {
                if store.entries.get(key) != Some(item) {
                    emit(
                        "WebAuthn.removeCredential",
                        json!({"authenticatorId":id,"credentialId":STANDARD.encode(URL.decode(key).unwrap())}),
                    );
                }
            }
            for (key, item) in &store.entries {
                if replica.sent.get(key) != Some(item) {
                    emit(
                        "WebAuthn.addCredential",
                        json!({"authenticatorId":id,"credential":item.native()}),
                    );
                }
            }
            replica.sent.clone_from(&store.entries);
            replica.pending = effects.len() - start;
        } else {
            emit("WebAuthn.enable", json!({"enableUI":false}));
            emit(
                "WebAuthn.addVirtualAuthenticator",
                json!({"options":{
                "protocol":"ctap2","ctap2Version":"ctap2_1","transport":"internal",
                "hasResidentKey":true,"hasUserVerification":true,"isUserVerified":true,
                "automaticPresenceSimulation":true}}),
            );
            self.authenticator = Some(Replica {
                pending: 2,
                ..Default::default()
            });
        }
    }

    pub(super) fn inherit_credentials(
        &mut self,
        store: &Store,
        resume: bool,
        effects: &mut Vec<Effect>,
    ) -> bool {
        self.sync_credentials(store, effects);
        if let Some(replica) = &mut self.authenticator {
            replica.resume = resume;
            replica.initializing = true;
            self.initializing += 1;
            true
        } else {
            false
        }
    }
}

impl State {
    fn sync_credentials(&mut self, context: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(store) = self.credentials.get(context) {
            for t in self
                .targets
                .iter_mut()
                .filter(|t| t.info.context == context)
            {
                t.sync_credentials(store, &mut effects);
            }
        }
        effects
    }

    pub(super) fn credential_reply(&mut self, session: &str, p: &Value) -> Vec<Effect> {
        let mut effects = Vec::new();
        let Some(t) = self.targets.iter_mut().find(|t| t.session == session) else {
            return effects;
        };
        let Some(replica) = &mut t.authenticator else {
            return effects;
        };
        if p.get("error").is_some() {
            replica.failed = true
        }
        if let Some(id) = p["result"]["authenticatorId"].as_str() {
            replica.id = Some(id.into())
        }
        replica.pending -= 1;
        if replica.pending != 0 {
            return effects;
        }
        if replica.id.is_none() {
            replica.failed = true
        }
        if let Some(store) = self.credentials.get(&t.info.context) {
            t.sync_credentials(store, &mut effects);
        }
        let replica = t.authenticator.as_mut().unwrap();
        if replica.pending == 0 && replica.initializing {
            replica.initializing = false;
            t.initializing -= 1;
            if replica.failed {
                t.initialization_error = Some("virtual authenticator initialization failed".into())
            }
            if replica.resume {
                effects.push((session.into(), "Runtime.runIfWaitingForDebugger", json!({})))
            }
        }
        effects
    }

    // An assertion updates the counter on its issuing page. Propagate the
    // result only to sibling replicas. Echoes from our own add/remove
    // calls must never refill a deleted fixture or cause a feedback loop.
    pub(super) fn credential_event(
        &mut self,
        session: &str,
        method: &str,
        p: &Value,
    ) -> Vec<Effect> {
        let Some(t) = self.targets.iter_mut().find(|t| t.session == session) else {
            return vec![];
        };
        let Some(replica) = &mut t.authenticator else {
            return vec![];
        };
        if replica.id.is_none() || replica.id.as_deref() != p["authenticatorId"].as_str() {
            return vec![];
        }
        let context = t.info.context.clone();
        let Some(store) = self.credentials.get_mut(&context) else {
            return vec![];
        };
        match method {
            "WebAuthn.credentialDeleted" if replica.pending == 0 => {
                let Some(id) = p["credentialId"]
                    .as_str()
                    .and_then(|v| STANDARD.decode(v).ok())
                else {
                    return vec![];
                };
                let id = URL.encode(id);
                replica.sent.remove(&id);
                store.entries.remove(&id);
            }
            "WebAuthn.credentialAdded" | "WebAuthn.credentialAsserted" => {
                let value = &p["credential"];
                let Some(id) = value["credentialId"]
                    .as_str()
                    .and_then(|v| STANDARD.decode(v).ok())
                else {
                    return vec![];
                };
                let id = URL.encode(id);
                let item = if method == "WebAuthn.credentialAdded" {
                    if replica.sent.contains_key(&id) {
                        return vec![];
                    }
                    if store.entries.len() >= LIMIT {
                        replica.failed = true;
                        return vec![];
                    }
                    let Ok(item) = VirtualCredential::registered(value) else {
                        replica.failed = true;
                        return vec![];
                    };
                    item
                } else {
                    let Some(existing) = store.entries.get(&id) else {
                        return vec![];
                    };
                    let Some(count) = value["signCount"].as_u64().and_then(|n| n.try_into().ok())
                    else {
                        replica.failed = true;
                        return vec![];
                    };
                    let mut item = (**existing).clone();
                    // Preserve the count in the browser's signed data,
                    // including a native unsigned-counter wraparound.
                    item.sign_count = count;
                    item
                };
                let item = Arc::new(item);
                replica.sent.insert(id.clone(), item.clone());
                store.entries.insert(id, item);
            }
            _ => return vec![],
        }
        self.sync_credentials(&context)
    }
}

/// Context-specific access to synthetic passkeys. This API never connects
/// to platform authenticators, extension tabs or existing user profiles.
pub struct VirtualCredentials<'a> {
    browser: &'a Browser,
    context: String,
}

impl Browser {
    /// Select a named test context, or the launched temporary profile with
    /// `None`. An attached or persistent browser cannot install fixtures.
    pub fn credentials(&self, context: Option<&str>) -> Result<VirtualCredentials<'_>> {
        self.virtual_credentials(
            self.setting_context("", &json!({"context":context.unwrap_or("")}))?,
        )
    }

    pub(super) fn virtual_credentials(&self, context: String) -> Result<VirtualCredentials<'_>> {
        ensure!(
            self.process.as_ref().is_some_and(|p| p.temporary.is_some()),
            "virtual credentials require a browser launched with an isolated temporary profile"
        );
        Ok(VirtualCredentials {
            browser: self,
            context,
        })
    }

    pub(super) async fn credential_command(
        &self,
        tab: &str,
        action: &str,
        p: &Value,
    ) -> Result<Value> {
        let fixtures = self.virtual_credentials(self.setting_context(tab, p)?)?;
        match action {
            "credentials-install" => fixtures.install().await?,
            "credentials-create" => {
                let options =
                    serde_json::from_value(p.get("options").cloned().unwrap_or(json!({})))?;
                return Ok(json!(fixtures.create(text(p, "rpId")?, options).await?));
            }
            "credentials-get" => {
                for key in ["rpId", "id"] {
                    ensure!(
                        p.get(key).is_none_or(Value::is_string),
                        "expected string {key}"
                    );
                }
                return Ok(json!(
                    fixtures.get(p["rpId"].as_str(), p["id"].as_str()).await?
                ));
            }
            "credentials-delete" => fixtures.delete(text(p, "id")?).await?,
            _ => bail!("unknown virtual credential operation"),
        }
        Ok(Value::Null)
    }
}

impl VirtualCredentials<'_> {
    async fn ready(&self) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(15),
            self.browser.wire.wait(|s| {
                for t in s
                    .targets
                    .iter()
                    .filter(|t| t.info.context == self.context && !t.storage_document)
                {
                    if let Some(replica) = &t.authenticator {
                        if replica.failed {
                            return Some(Err(anyhow::anyhow!(
                                "browser rejected a virtual authenticator operation"
                            )));
                        }
                        if replica.pending > 0 {
                            return None;
                        }
                    }
                }
                Some(Ok(()))
            }),
        )
        .await
        .context("virtual authenticator timed out")??
    }

    async fn change(&self, apply: impl FnOnce(&mut Store) -> Result<()>) -> Result<()> {
        self.ready().await?;
        let effects = self.browser.wire.state(|s| -> Result<_> {
            let store = s.credentials.entry(self.context.clone()).or_default();
            apply(store)?;
            Ok(s.sync_credentials(&self.context))
        })?;
        // Finish updating replicas even if the script stops waiting between
        // this write and the browser's acknowledgement.
        self.browser.wire.release_all(effects);
        self.ready().await
    }

    /// Enable virtual authenticators on current pages and future popups.
    pub async fn install(&self) -> Result<()> {
        self.change(|store| {
            store.installed = true;
            Ok(())
        })
        .await
    }

    /// Generate or import one fixture. Seeding alone never starts interception.
    pub async fn create(
        &self,
        rp_id: &str,
        options: CredentialOptions,
    ) -> Result<VirtualCredential> {
        let item = VirtualCredential::create(rp_id, options)?;
        self.change(|store| {
            ensure!(store.entries.len() < LIMIT, "too many virtual credentials");
            ensure!(
                !store.entries.contains_key(&item.id),
                "virtual credential already exists"
            );
            store
                .entries
                .insert(item.id.clone(), Arc::new(item.clone()));
            Ok(())
        })
        .await?;
        Ok(item)
    }

    /// Return copies, optionally narrowed to an RP and a credential ID.
    pub async fn get(
        &self,
        rp_id: Option<&str>,
        id: Option<&str>,
    ) -> Result<Vec<VirtualCredential>> {
        self.ready().await?;
        Ok(self.browser.wire.state(|s| {
            s.credentials
                .get(&self.context)
                .into_iter()
                .flat_map(|store| store.entries.values())
                .filter(|item| {
                    rp_id.is_none_or(|rp| rp == item.rp_id) && id.is_none_or(|key| key == item.id)
                })
                .map(|item| (**item).clone())
                .collect()
        }))
    }

    /// Remove the fixture across all pages of this context.
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.change(|store| {
            store.entries.remove(id);
            Ok(())
        })
        .await
    }

    /// Validate an entire state before changing the test environment.
    pub async fn restore(&self, items: Vec<VirtualCredential>) -> Result<()> {
        ensure!(items.len() <= LIMIT, "too many virtual credentials");
        let mut entries = Entries::new();
        for item in items {
            item.validate_fields()?;
            ensure!(
                public_key(&secret_key(&item.private_key)?)? == item.public_key,
                "test key pair does not match"
            );
            ensure!(
                entries.insert(item.id.clone(), Arc::new(item)).is_none(),
                "duplicate virtual credential"
            );
        }
        self.change(|store| {
            store.installed = true;
            store.entries = entries;
            Ok(())
        })
        .await
    }

    /// Remove synthetic credentials without enabling interception in
    /// a context where only the fixture store has been used.
    pub async fn clear(&self) -> Result<()> {
        self.change(|store| {
            store.entries.clear();
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_keys_round_trip_and_require_matching_pairs() -> Result<()> {
        let first = VirtualCredential::create("localhost", CredentialOptions::default())?;
        let second = VirtualCredential::create("localhost", CredentialOptions::default())?;
        assert!(first != second);
        assert!(VirtualCredential::registered(&first.native())? == first);
        let mut options: CredentialOptions = serde_json::from_value(json!(first))?;
        options.public_key = Some(second.public_key);
        assert!(VirtualCredential::create("localhost", options).is_err());
        assert!(serde_json::from_value::<CredentialOptions>(json!({"signCount":-1})).is_err());
        Ok(())
    }
}

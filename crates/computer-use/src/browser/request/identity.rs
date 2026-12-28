//! TLS identities belong to one request context. Resolve the effective
//! HTTPS origin for every new socket, including after a redirect. An
//! HTTPS proxy has an independent handshake and never sees this identity.
use super::super::route::origin;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::Uri;
use hyper_rustls::ConfigBuilderExt;
use p12_keystore::{KeyStore, KeyStoreEntry, Pkcs12ImportPolicy, Pkcs12Limits};
use pkcs8::{EncryptedPrivateKeyInfoRef, SecretDocument, der::Decode};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject},
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

type Chain = Vec<CertificateDer<'static>>;
type Key = PrivateKeyDer<'static>;
const MAX_IDENTITIES: usize = 16;
const MAX_MATERIAL: usize = 1 << 20;

#[derive(Clone, Default)]
pub(in crate::browser) struct Certificates(Option<Arc<BTreeMap<String, Arc<ClientConfig>>>>);

impl Certificates {
    // Only certificate imports use blocking workers. Keep the permit
    // inside the worker so cancellation cannot queue unbounded imports.
    pub async fn load(entries: Value) -> Result<Self> {
        static IMPORTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = IMPORTS.acquire().await?;
        tokio::task::spawn_blocking(move || {
            let _guard = permit;
            Self::parse(&entries)
        })
        .await?
    }

    pub fn parse(entries: &Value) -> Result<Self> {
        let rows = entries
            .as_array()
            .context("clientCertificates must be an array")?;
        ensure!(rows.len() <= MAX_IDENTITIES, "too many client certificates");
        let mut configs = BTreeMap::new();
        let mut size = 0;
        for item in rows {
            let url = origin(
                item["origin"]
                    .as_str()
                    .context("expected a client certificate origin")?,
            )?;
            ensure!(
                url.scheme() == "https"
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "client certificates require an exact HTTPS origin"
            );
            let name = url.origin().ascii_serialization();
            ensure!(
                !configs.contains_key(&name),
                "duplicate client certificate origin"
            );
            let mut read = |field: &str| -> Result<Vec<u8>> {
                let encoded = item[field]
                    .as_str()
                    .context("expected inline client certificate bytes")?;
                size += encoded.len();
                ensure!(
                    size <= MAX_MATERIAL,
                    "client certificates exceed 1 MiB encoded"
                );
                STANDARD
                    .decode(encoded)
                    .context("invalid client certificate encoding")
            };
            ensure!(
                item.as_object().unwrap().keys().all(|s| matches!(
                    s.as_str(),
                    "origin" | "cert" | "key" | "pfx" | "passphrase" | "ca"
                )),
                "unexpected client certificate field. Resolve file paths in the host"
            );
            let password = item
                .get("passphrase")
                .map(|v| {
                    v.as_str()
                        .context("expected a client certificate passphrase")
                })
                .transpose()?;
            ensure!(
                password.is_none_or(|v| v.len() <= 4096),
                "client certificate passphrase too long"
            );
            let identity = if item.get("pfx").is_some() {
                ensure!(
                    item.get("cert").is_none() && item.get("key").is_none(),
                    "choose PFX or cert and key"
                );
                Some(archive(&read("pfx")?, password.unwrap_or_default())?)
            } else if item.get("cert").is_some() || item.get("key").is_some() {
                let cert = read("cert")?;
                let key = read("key")?;
                Some((certificates(cert)?, private_key(key, password)?))
            } else {
                // A test server may use a private trust root without
                // requesting a client identity. Never silently fall back
                // to anonymous TLS for an incomplete identity.
                ensure!(
                    item.get("ca").is_some() && password.is_none(),
                    "expected a private CA, a certificate and key, or a PFX identity"
                );
                None
            };
            // Give each origin a distinct session cache as well as its
            // own key. TLS resumption is otherwise scoped by hostname and
            // could cross ports or share state with a proxy handshake.
            let builder = super::connection::tls_builder();
            let builder = if item.get("ca").is_some() {
                // A private test CA replaces roots only for this origin.
                // The verifier still checks the hostname and certificate.
                let mut roots = RootCertStore::empty();
                for ca in certificates(read("ca")?)? {
                    roots.add(ca)?
                }
                builder.with_root_certificates(roots)
            } else {
                builder.with_webpki_roots()
            };
            let mut cfg = match identity {
                Some((chain, key)) => builder
                    .with_client_auth_cert(chain, key)
                    .context("invalid or mismatched client certificate and private key")?,
                None => builder.with_no_client_auth(),
            };
            cfg.alpn_protocols = super::connection::destination_protocols();
            configs.insert(name, Arc::new(cfg));
        }
        Ok(Self((!configs.is_empty()).then(|| Arc::new(configs))))
    }

    pub fn matches(&self, url: &url::Url) -> bool {
        self.0
            .as_ref()
            .is_some_and(|configs| configs.contains_key(&url.origin().ascii_serialization()))
    }

    pub fn select(&self, uri: &Uri) -> Option<Arc<ClientConfig>> {
        let configs = self.0.as_ref()?;
        if uri.scheme_str() != Some("https") {
            return None;
        }
        let url = url::Url::parse(&format!("https://{}", uri.authority()?)).ok()?;
        configs.get(&url.origin().ascii_serialization()).cloned()
    }
}

fn certificates(data: Vec<u8>) -> Result<Chain> {
    let chain = if data.trim_ascii_start().starts_with(b"-----BEGIN") {
        CertificateDer::pem_slice_iter(&data).collect::<Result<Vec<_>, _>>()?
    } else {
        vec![CertificateDer::from(data)]
    };
    ensure!(
        !chain.is_empty() && chain.len() <= 32,
        "expected a client certificate chain"
    );
    Ok(chain)
}

fn private_key(data: Vec<u8>, password: Option<&str>) -> Result<Key> {
    let raw = data.trim_ascii_start();
    let pem = raw.starts_with(b"-----BEGIN");
    let document;
    let encrypted = if raw.starts_with(b"-----BEGIN ENCRYPTED PRIVATE KEY-----") {
        document = SecretDocument::from_pem(std::str::from_utf8(raw)?)?.1;
        Some(EncryptedPrivateKeyInfoRef::from_der(document.as_bytes())?)
    } else if pem {
        return PrivateKeyDer::from_pem_slice(&data).context("invalid client private key");
    } else {
        EncryptedPrivateKeyInfoRef::from_der(&data).ok()
    };
    if let Some(info) = encrypted {
        // Both the file and its work factor can be untrusted inputs.
        // Only bounded, library-supported imports may occupy a worker.
        let params = info
            .encryption_algorithm
            .pbes2()
            .and_then(|p| p.kdf.pbkdf2())
            .context("expected an encrypted PKCS#8 key using PBES2 and PBKDF2")?;
        ensure!(
            params.iteration_count <= 1_000_000,
            "client key exceeds import work limit"
        );
        let key = info
            .decrypt(password.context("encrypted client key requires a passphrase")?)
            .map_err(|_| anyhow::anyhow!("cannot open encrypted client key"))?;
        return Ok(PrivatePkcs8KeyDer::from(key.as_bytes().to_vec()).into());
    }
    PrivateKeyDer::try_from(data).map_err(|_| anyhow::anyhow!("invalid client private key"))
}

fn archive(data: &[u8], password: &str) -> Result<(Chain, Key)> {
    let limits = Pkcs12Limits::default()
        .allow_scrypt(false)
        .max_kdf_cost(3_000_000);
    let store =
        KeyStore::from_pkcs12_with_limits(data, password, Pkcs12ImportPolicy::Strict, &limits)
            .map_err(|_| anyhow::anyhow!("cannot open client certificate archive"))?;
    let mut pairs = store.entries().filter_map(|(_, item)| match item {
        KeyStoreEntry::PrivateKeyChain(chain) => Some(chain),
        _ => None,
    });
    let pair = pairs
        .next()
        .context("missing client certificate and key in PFX")?;
    if pairs.next().is_some() {
        bail!("expected one identity in PFX")
    }
    let chain = pair
        .certs()
        .iter()
        .map(|cert| CertificateDer::from(cert.as_der().to_vec()))
        .collect();
    Ok((
        chain,
        PrivatePkcs8KeyDer::from(pair.key().as_der().to_vec()).into(),
    ))
}

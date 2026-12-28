//! HAR files are untrusted data. The caller owns file access. Embedded
//! archives are self-contained and never fall back to host files.
use super::archive;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

/// Read a plain or ZIP-compressed HTTP archive, converting attachments
/// to inline bytes suitable for the `route-from-har` command. The resolver
/// receives a relative resource name and a byte limit, only for a plain
/// HAR. Authorize the resolved file against the embedding application's
/// policy, or return an error to disable external resources altogether.
pub fn read_har(
    bytes: &[u8],
    mut resource: impl FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<Value> {
    let mut budget = (64usize << 20)
        .checked_sub(bytes.len())
        .context("HAR exceeds 64 MiB")?;
    let zip = bytes
        .starts_with(b"PK\x03\x04")
        .then(|| archive::members(bytes))
        .transpose()?;
    let manifest = if let Some(files) = &zip {
        let mut logs = files.iter().filter(|(name, _)| name.ends_with(".har"));
        let (_, data) = logs.next().context("ZIP contains no .har file")?;
        ensure!(logs.next().is_none(), "ZIP contains multiple HAR files");
        budget = (64 << 20) - data.len();
        data.as_slice()
    } else {
        bytes
    };
    let mut har: Value = serde_json::from_slice(manifest)?;
    // A fallback route can skip a missing entry list. Fail-closed
    // routing validates that list when compiling the rule.
    let Some(entries) = har
        .pointer_mut("/log/entries")
        .and_then(Value::as_array_mut)
    else {
        return Ok(har);
    };
    ensure!(entries.len() <= 10000, "archive has too many entries");
    for entry in entries {
        for path in ["/request/postData", "/response/content"] {
            let Some(obj) = entry.pointer_mut(path).and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(name) = obj.remove("_file").or_else(|| obj.remove("_sha1")) else {
                continue;
            };
            let name = name.as_str().context("expected HAR resource name")?;
            // Playwright leaves the required HAR postData.text field
            // empty when the bytes are stored in an attachment. A real
            // inline body alongside a file would still be ambiguous.
            if path == "/request/postData" && obj.get("text").is_some_and(|v| v == "") {
                obj.remove("text");
            }
            ensure!(
                !obj.contains_key("_sha1") && !obj.contains_key("text"),
                "ambiguous HAR content"
            );
            let data;
            let body = if let Some(files) = &zip {
                files
                    .get(name)
                    .context("HAR resource missing from ZIP")?
                    .as_slice()
            } else {
                // Only read content-addressed attachments. A crafted HAR
                // cannot name an unrelated local file as a response body.
                let name = name.replace('\\', "/");
                ensure!(
                    name.len() <= 1024
                        && !name.contains(['\0', ':'])
                        && !name.split('/').any(|s| matches!(s, "" | "." | "..")),
                    "invalid HAR resource path"
                );
                let file = name.rsplit('/').next().unwrap();
                let (hash, extension) = file
                    .split_once('.')
                    .context("invalid HAR attachment name")?;
                ensure!(
                    hash.len() == 40
                        && hash.bytes().all(|c| c.is_ascii_hexdigit())
                        && !extension.is_empty()
                        && extension.len() <= 32
                        && extension
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "invalid HAR attachment name"
                );
                data = resource(&name, budget)?;
                ensure!(data.len() <= budget, "HAR resources exceed 64 MiB");
                ensure!(
                    hash.eq_ignore_ascii_case(&format!("{:x}", Sha1::digest(&data))),
                    "HAR attachment content does not match its name"
                );
                &data
            };
            // Charge every reference, even if a small archive aliases
            // a single large response from thousands of entries.
            budget = budget
                .checked_sub(body.len())
                .context("HAR resources exceed 64 MiB")?;
            obj.insert("encoding".into(), json!("base64"));
            obj.insert("text".into(), Value::String(STANDARD.encode(body)));
        }
    }
    Ok(har)
}

/// What to keep for HTTP entities. ZIP export defaults to attachments
/// when a command has no explicit content policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HarContent {
    #[default]
    Embed,
    Attach,
    Omit,
}

/// Minimal recordings omit diagnostic fields that replay does not use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HarMode {
    #[default]
    Full,
    Minimal,
}

/// Match complete URLs by glob, or search with a bounded regular expression.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum HarFilter {
    Glob(String),
    Regex {
        regex: String,
        #[serde(default)]
        flags: String,
    },
}

/// Policy for a context recording. Destinations remain with the embedding
/// application. No file name is passed to the browser.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarOptions {
    pub mode: HarMode,
    pub content: HarContent,
    pub url_filter: Option<HarFilter>,
}

/// A self-contained HTTP archive. For a plain HAR, serialize
/// manifest as JSON and publish resources relative to it. Alternatively
/// use the ZIP representation, which includes every attachment.
#[derive(Debug, Default)]
pub struct HarArchive {
    pub manifest: Value,
    pub resources: std::collections::BTreeMap<String, Vec<u8>>,
}

impl HarArchive {
    /// Encode the archive without creating temporary files.
    pub fn zip(&self) -> Result<Vec<u8>> {
        let mut zip = archive::Archive::default();
        zip.add("har.har", &serde_json::to_vec(&self.manifest)?)?;
        for (key, body) in &self.resources {
            zip.add(key, body)?;
        }
        Ok(zip.finish())
    }

    pub(super) fn new(engine: &str, product: &str, mode: HarMode, pages: Vec<Value>) -> Self {
        let mut log = json!({"version":"1.2","creator":{"name":"CyberHand","version":env!("CARGO_PKG_VERSION")},"entries":[]});
        if mode == HarMode::Full {
            log["pages"] = Value::Array(pages);
            log["browser"] =
                json!({"name":engine,"version":product.rsplit('/').next().unwrap_or(product)});
        }
        let mut manifest = json!({});
        manifest["log"] = log;
        Self {
            manifest,
            resources: Default::default(),
        }
    }

    pub(super) fn add(
        &mut self,
        mut entry: Value,
        mode: HarMode,
        content: HarContent,
    ) -> Result<()> {
        let response = &mut entry["response"];
        if let Some(size) = response["content"]["size"].as_u64()
            && response["content"]["text"].is_string()
        {
            let encoded = response["bodySize"].as_u64().unwrap_or(size);
            response["bodySize"] = json!(encoded);
            response["content"]["compression"] =
                json!(size as i64 - encoded.min(i64::MAX as u64) as i64);
        }
        // Even minimal mode keeps the URL, method, headers, status,
        // redirect target and exact bytes required to match a request.
        if mode == HarMode::Minimal {
            entry
                .as_object_mut()
                .unwrap()
                .retain(|k, _| matches!(k.as_str(), "request" | "response"));
            entry["request"]
                .as_object_mut()
                .unwrap()
                .retain(|k, _| matches!(k.as_str(), "url" | "method" | "headers" | "postData"));
            entry["response"].as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "status"
                        | "statusText"
                        | "headers"
                        | "content"
                        | "redirectURL"
                        | "_failureText"
                )
            });
            if let Some(c) = entry["response"]["content"].as_object_mut() {
                c.remove("size");
                c.remove("compression");
            }
        }
        for path in ["/request/postData", "/response/content"] {
            let Some(obj) = entry.pointer_mut(path).and_then(Value::as_object_mut) else {
                continue;
            };
            if content == HarContent::Omit {
                for key in ["text", "encoding", "params", "_file"] {
                    obj.remove(key);
                }
                continue;
            }
            let Some(Value::String(text)) = obj.remove("text") else {
                continue;
            };
            let base64 = obj.remove("encoding").is_some_and(|v| v == "base64");
            let mime = obj
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap()
                .trim()
                .to_ascii_lowercase();
            let bytes = if base64 {
                STANDARD.decode(text)?
            } else {
                text.into_bytes()
            };
            if content == HarContent::Attach {
                // Suffixes come exclusively from this table. Never turn
                // a MIME parameter or a URL component into a host path.
                let ext = match mime.as_str() {
                    "text/plain" => "txt",
                    "text/html" => "html",
                    "text/css" => "css",
                    "application/json" => "json",
                    "application/xml" | "text/xml" => "xml",
                    "text/javascript" | "application/javascript" => "js",
                    "application/pdf" => "pdf",
                    "image/jpeg" => "jpg",
                    "image/png" => "png",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    "image/svg+xml" => "svg",
                    "font/woff2" => "woff2",
                    "font/woff" => "woff",
                    "application/x-www-form-urlencoded" => "txt",
                    _ => "bin",
                };
                let name = format!("{:x}.{ext}", Sha1::digest(&bytes));
                obj.insert("_file".into(), Value::String(name.clone()));
                if let Some(saved) = self.resources.get(&name) {
                    ensure!(*saved == bytes, "conflicting HAR resource contents");
                } else {
                    self.resources.insert(name, bytes);
                }
            } else {
                let textual = path == "/request/postData"
                    || mime.starts_with("text/")
                    || ["json", "xml", "javascript", "x-www-form-urlencoded"]
                        .iter()
                        .any(|suffix| mime.ends_with(suffix));
                if textual && let Ok(text) = std::str::from_utf8(&bytes) {
                    obj.insert("text".into(), Value::String(text.into()));
                } else {
                    obj.insert("text".into(), Value::String(STANDARD.encode(bytes)));
                    obj.insert("encoding".into(), json!("base64"));
                }
            }
        }
        self.manifest["log"]["entries"]
            .as_array_mut()
            .unwrap()
            .push(entry);
        Ok(())
    }

    pub(super) fn result(mut self, zip: bool) -> Result<Value> {
        if zip {
            return Ok(json!({"mime":"application/zip","base64":STANDARD.encode(self.zip()?)}));
        }
        if !self.resources.is_empty() {
            let resources = self
                .resources
                .into_iter()
                .map(|(name, bytes)| (name, Value::String(STANDARD.encode(bytes))))
                .collect();
            self.manifest["resources"] = Value::Object(resources);
        }
        Ok(self.manifest)
    }
}

// Use native phase boundaries where available. A missing DNS or TLS
// phase is common on a reused connection and must not count twice.
// Network duration is measured in milliseconds on all three engines.
pub(super) fn details(row: &mut Value, d: &Value) {
    let duration = row["time"].as_f64().unwrap_or(0.);
    let native = &d["timing"];
    let phase = |start: &str, end: &str| {
        let first = native[start].as_f64().unwrap_or(-1.);
        let last = native[end].as_f64().unwrap_or(-1.);
        if first >= 0. && last >= first {
            last - first
        } else {
            -1.
        }
    };
    let dns = phase("dnsStart", "dnsEnd");
    let connect = phase("connectStart", "connectEnd");
    let ssl = phase("sslStart", "sslEnd");
    let send = phase("sendStart", "sendEnd").max(0.);
    let receive = native["receiveHeadersEnd"]
        .as_f64()
        .filter(|v| *v >= 0.)
        .or_else(|| d["responseStart"].as_f64())
        .map(|v| (duration - v).clamp(0., duration))
        .unwrap_or(0.);
    let wait = (duration - dns.max(0.) - connect.max(0.) - send - receive).max(0.);
    row["timings"] = json!({"blocked":-1,"dns":dns,"connect":connect,"ssl":ssl,"send":send,"wait":wait,"receive":receive});
    row["_resourceType"] = json!(
        d["resourceType"]
            .as_str()
            .unwrap_or("other")
            .to_ascii_lowercase()
    );
    for (source, key) in [
        ("address", "serverIPAddress"),
        ("port", "_serverPort"),
        ("securityDetails", "_securityDetails"),
    ] {
        if let Some(v) = d.get(source).filter(|v| !v.is_null()) {
            row[key] = v.clone();
        }
    }
    let request = &mut row["request"];
    let mut sent = Vec::new();
    for header in request["headers"].as_array().into_iter().flatten() {
        if !header["name"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("cookie"))
        {
            continue;
        }
        for pair in header["value"]
            .as_str()
            .unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let (name, value) = pair.split_once('=').unwrap_or(("", pair));
            sent.push(json!({"name":name,"value":value}));
        }
    }
    request["cookies"] = Value::Array(sent);
    let res = &mut row["response"];
    let mut received = Vec::new();
    let mut length = None;
    for header in res["headers"].as_array().into_iter().flatten() {
        let name = header["name"].as_str().unwrap_or("");
        let value = header["value"].as_str().unwrap_or("");
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse::<u64>().ok();
        }
        if !name.eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        // Preserve the server's attributes instead of applying the
        // acceptance policy of a new cookie jar during diagnostics.
        let Ok(cookie) = cookie::Cookie::parse(value) else {
            continue;
        };
        let mut item = json!({"name":cookie.name(),"value":cookie.value()});
        if let Some(v) = cookie.domain() {
            item["domain"] = json!(v)
        }
        if let Some(v) = cookie.path() {
            item["path"] = json!(v)
        }
        if let Some(v) = cookie.http_only() {
            item["httpOnly"] = json!(v)
        }
        if let Some(v) = cookie.secure() {
            item["secure"] = json!(v)
        }
        if let Some(v) = cookie.same_site() {
            item["sameSite"] = json!(v.to_string())
        }
        if let Some(expires) = cookie.expires_datetime()
            && let Ok(time) = expires.format(&time::format_description::well_known::Rfc3339)
        {
            item["expires"] = json!(time);
        }
        received.push(item);
    }
    res["cookies"] = Value::Array(received);
    res["_transferSize"] = d
        .get("bytes")
        .filter(|v| v.is_number())
        .cloned()
        .unwrap_or(json!(-1));
    if let Some(len) = length {
        res["bodySize"] = json!(len);
    } else if d["method"] == "HEAD" || d["status"] == 204 || d["status"] == 304 {
        res["bodySize"] = json!(0);
    } else {
        res["bodySize"] = json!(-1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn log(name: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"log":{"entries":[{"response":{"content":{"_file":name}}}]}}))
            .unwrap()
    }
    #[test]
    fn zip_never_resolves_a_host_path() {
        let mut zip = archive::Archive::default();
        zip.add("trace.har", &log("item.bin")).unwrap();
        zip.add("item.bin", &[0, 255, 1]).unwrap();
        let value = read_har(&zip.finish(), |_, _| panic!()).unwrap();
        assert_eq!(
            value["log"]["entries"][0]["response"]["content"]["text"],
            "AP8B"
        );
        let mut zip = archive::Archive::default();
        zip.add("trace.har", &log("missing.bin")).unwrap();
        assert!(read_har(&zip.finish(), |_, _| panic!()).is_err());
    }
    #[test]
    fn external_files_must_be_content_addressed() {
        let name = format!("resources/{:x}.txt", Sha1::digest(b"Hello"));
        assert!(read_har(&log(&name), |_, _| Ok(b"Hello".to_vec())).is_ok());
        assert!(read_har(&log(&name), |_, _| Ok(b"Other".to_vec())).is_err());
        for path in [
            "passwords.txt",
            "../secret",
            "C:/key",
            &format!("../{name}"),
            &format!("\\{name}"),
        ] {
            assert!(read_har(&log(path), |_, _| panic!()).is_err());
        }
    }
}

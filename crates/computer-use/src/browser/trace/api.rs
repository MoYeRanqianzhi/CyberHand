//! API traffic has no renderer and no page ID. Each logical call owns
//! one trace action and zero or more HTTP exchanges. A redirect, retry
//! or authentication challenge has its own headers, body and clock.
use super::{Chunk, Trace, disk};
use crate::browser::{
    HarArchive, HarContent, HarMode, HarOptions,
    actions::text,
    har,
    network::har as recording,
    request::{connection::Hop, headers::Spellings},
    route::url_pattern,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::{HeaderMap, Method, header};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::Mutex;
use url::Url;
use uuid::Uuid;

struct Recording {
    id: Uuid,
    options: HarOptions,
    filter: Option<Regex>,
    archive: HarArchive,
    issued: usize,
    order: Vec<usize>,
    bytes: usize,
    error: Option<anyhow::Error>,
}

/// Scoped HTTP tracing for [super::super::ApiRequestContext::fetch_traced]
/// and [super::super::Browser::fetch_traced]. Keep one instance per API
/// context. An unfinished recording never publishes a ZIP. Live traces
/// use a private temporary directory unless the host supplies one.
#[derive(Default)]
pub struct ApiTracing {
    // Fetches borrow this recorder concurrently. Only journal updates
    // acquire a lock, never network waits or the async archive writer.
    // Starting, rotating and stopping still require exclusive ownership.
    trace: Option<Mutex<Trace>>,
    har: Option<Mutex<Recording>>,
    reference: Option<String>,
    directory: Option<std::path::PathBuf>,
}

impl ApiTracing {
    /// Retain intermediate files under a host-selected directory. The
    /// script selects only a single file-name prefix, never this path.
    pub fn with_directory(directory: impl Into<std::path::PathBuf>) -> Self {
        Self {
            directory: Some(directory.into()),
            ..Default::default()
        }
    }
    /// True while a trace (including a gap between chunks) or a HAR
    /// recording is open.
    pub fn is_active(&self) -> bool {
        self.har.is_some() || self.trace.is_some()
    }

    /// Start an independent archive. It may overlap with a trace.
    pub fn start_har(&mut self, options: HarOptions) -> Result<Uuid> {
        ensure!(self.har.is_none(), "API archive already recording");
        let filter = options
            .url_filter
            .as_ref()
            .map(|v| url_pattern(&json!(v)))
            .transpose()?;
        let id = Uuid::new_v4();
        let mut archive = HarArchive::new("", "", options.mode, Vec::new());
        archive.manifest["log"]
            .as_object_mut()
            .unwrap()
            .remove("browser");
        self.har = Some(Mutex::new(Recording {
            id,
            options,
            archive,
            filter,
            bytes: 0,
            issued: 0,
            order: Vec::new(),
            error: None,
        }));
        Ok(id)
    }
    /// Finish only the specified recording. A stale handle cannot close
    /// a later archive in the same context.
    pub fn stop_har(&mut self, id: Uuid) -> Result<HarArchive> {
        ensure!(
            self.har
                .as_mut()
                .is_some_and(|h| h.get_mut().unwrap().id == id),
            "API recording no longer active"
        );
        let mut har = self.har.take().unwrap().into_inner().unwrap();
        if let Some(error) = har.error {
            return Err(error);
        }
        // Keep request order even if a later response arrived first.
        // HAR replay uses the first matching entry for duplicate URLs.
        if !har.order.is_sorted() {
            let entries = har.archive.manifest["log"]["entries"]
                .as_array_mut()
                .unwrap();
            let mut ordered: Vec<_> = har.order.into_iter().zip(entries.drain(..)).collect();
            ordered.sort_unstable_by_key(|(index, _)| *index);
            entries.extend(ordered.into_iter().map(|(_, entry)| entry));
        }
        Ok(har.archive)
    }
    /// Handle the same tracing, chunk and group commands as a browser
    /// context. Binary results are encoded as ZIP data for the host.
    pub async fn command(&mut self, p: &Value) -> Result<Value> {
        match text(p, "action")? {
            "har-start" => {
                Ok(json!({"identifier":self.start_har(recording::options(p)?)?.to_string()}))
            }
            "har-stop" => {
                let archive = self.stop_har(Uuid::parse_str(text(p, "identifier")?)?)?;
                let zip = recording::zipped(p);
                tokio::task::spawn_blocking(move || archive.result(zip)).await?
            }
            "tracing-start" => {
                ensure!(self.trace.is_none(), "API context is already tracing");
                let prepared = disk::Prepared::open(p, self.directory.clone(), None).await?;
                let trace = Trace::start(p, 0, &Value::Null, "", prepared)?;
                let output = trace.disk.clone();
                if let Some(record) = &output {
                    record.writer.sync().await?
                }
                self.trace = Some(Mutex::new(trace));
                self.reference
                    .get_or_insert_with(|| format!("request-context@{}", Uuid::new_v4()));
                super::finish(p, None, output).await
            }
            action => {
                let trace = self
                    .trace
                    .as_mut()
                    .context("start API tracing first")?
                    .get_mut()
                    .unwrap();
                let prepared = disk::Prepared::open(p, None, trace.disk.clone()).await?;
                let chunk = trace.change(p, &Value::Null, "", prepared)?;
                let output = trace.disk.clone();
                if action == "tracing-stop" {
                    self.trace = None
                }
                if let Some(record) = &output
                    && let Err(error) = record.writer.sync().await
                {
                    self.trace = None;
                    return Err(error);
                }
                super::finish(p, chunk, output).await
            }
        }
    }
    fn with_chunk<T>(&self, f: impl FnOnce(&mut Chunk) -> Option<T>) -> Option<T> {
        f(self.trace.as_ref()?.lock().unwrap().chunk.as_mut()?)
    }
    pub(in crate::browser) fn begin(
        &self,
        url: &str,
        opts: &Value,
        location: Option<&Value>,
    ) -> Call<'_> {
        let action = self.with_chunk(|c| {
            if c.truncated || c.actions >= 8192 {
                c.truncated = true;
                return None;
            }
            let method = opts["method"]
                .as_str()
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let label = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .unwrap_or(url);
            Some(c.begin(
                "APIRequestContext",
                &format!("{method} {label}"),
                "fetch",
                json!({"method":method,"url":url}),
                location,
            ))
        });
        Call {
            tracing: self,
            action,
        }
    }
}

pub(in crate::browser) struct Call<'a> {
    tracing: &'a ApiTracing,
    action: Option<String>,
}
impl Drop for Call<'_> {
    fn drop(&mut self) {
        if self.action.is_some() {
            self.end(Some("Cancelled".into()))
        }
    }
}
impl Call<'_> {
    pub fn end(&mut self, error: Option<String>) {
        if let Some(id) = self.action.take() {
            self.tracing.with_chunk(|c| {
                c.end(&id, error);
                Some(())
            });
        }
    }
    pub fn exchange<'a>(
        &'a mut self,
        url: &Url,
        method: &Method,
        fields: &HeaderMap,
        spellings: &Spellings,
        body: &[u8],
    ) -> Exchange<'a> {
        let trace = self
            .tracing
            .trace
            .as_ref()
            .filter(|t| t.lock().unwrap().accepts_network(1));
        let har = self.tracing.har.as_ref().and_then(|journal| {
            let mut r = journal.lock().unwrap();
            if r.error.is_some() || r.filter.as_ref().is_some_and(|f| !f.is_match(url.as_str())) {
                return None;
            }
            let index = r.issued;
            r.issued += 1;
            Some((journal, index))
        });
        let entry = if trace.is_some() || har.is_some() {
            let mut headers = pairs(fields, spellings);
            if !fields.contains_key(header::HOST) {
                headers.push(json!({"name":"Host","value":&url[url::Position::BeforeHost..url::Position::AfterPort]}));
            }
            if !body.is_empty() && !fields.contains_key(header::CONTENT_LENGTH) {
                headers.push(json!({"name":"Content-Length","value":body.len().to_string()}))
            }
            let query = url
                .query_pairs()
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect::<Vec<_>>();
            let mut row = json!({"request":{"method":method.as_str(),"url":url.as_str(),"httpVersion":"HTTP/1.1",
                "headers":headers,"queryString":query,"headersSize":-1,"bodySize":body.len()},
                "response":{"status":0,"statusText":"","headers":[],"headersSize":-1,"bodySize":-1,"redirectURL":"",
                "httpVersion":"HTTP/1.1","content":{"mimeType":"","size":-1}},"cache":{}});
            if !body.is_empty() {
                let mime = header_value(fields, &header::CONTENT_TYPE);
                if let Ok(data) = std::str::from_utf8(body) {
                    recording::entity(&mut row, data, false, mime);
                } else {
                    recording::entity(&mut row, &STANDARD.encode(body), true, mime);
                }
            }
            Some(row)
        } else {
            None
        };
        Exchange {
            trace,
            har,
            entry,
            reference: self.tracing.reference.as_deref(),
            hop: Hop::start(),
        }
    }
}

fn pairs(fields: &HeaderMap, spellings: &Spellings) -> Vec<Value> {
    fields
        .iter()
        .map(|(key, value)| {
            let name = spellings
                .get(key.as_str())
                .map(String::as_str)
                .unwrap_or_else(|| key.as_str());
            json!({"name":name,"value":String::from_utf8_lossy(value.as_bytes())})
        })
        .collect()
}

fn header_value<'a>(fields: &'a HeaderMap, key: &header::HeaderName) -> &'a str {
    fields.get(key).and_then(|v| v.to_str().ok()).unwrap_or("")
}

pub(in crate::browser) struct Exchange<'a> {
    trace: Option<&'a Mutex<Trace>>,
    har: Option<(&'a Mutex<Recording>, usize)>,
    reference: Option<&'a str>,
    entry: Option<Value>,
    pub hop: Hop,
}

impl Exchange<'_> {
    pub fn headers<B>(
        &mut self,
        response: &hyper::Response<B>,
        reason: &str,
        raw: &[(String, String)],
    ) {
        self.hop.headers(response);
        let Some(row) = self.entry.as_mut() else {
            return;
        };
        let fields = response.headers();
        let status = response.status();
        // Only the response reveals what ALPN selected for this hop.
        // HTTP/2 transmits lowercase field names on all streams.
        if response.version() == hyper::Version::HTTP_2 {
            row["request"]["httpVersion"] = json!("HTTP/2.0");
            if let Some(fields) = row["request"]["headers"].as_array_mut() {
                for field in fields {
                    if let Value::String(name) = &mut field["name"] {
                        name.make_ascii_lowercase();
                    }
                }
            }
        }
        let res = &mut row["response"];
        res["status"] = json!(status.as_u16());
        res["statusText"] = json!(reason);
        res["httpVersion"] = json!(format!("{:?}", response.version()));
        res["headers"] = Value::Array(
            raw.iter()
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect(),
        );
        res["redirectURL"] = json!(header_value(fields, &header::LOCATION));
        res["content"]["mimeType"] = json!(header_value(fields, &header::CONTENT_TYPE));
    }
    // Final entities are decompressed exactly once by the transport.
    // A redirect can be followed without reading its body and reports
    // an unknown size, distinct from the empty body of a 204.
    pub fn record(&mut self, body: Option<(&[u8], usize)>, failure: Option<&str>) {
        self.hop.finish();
        let Some(mut row) = self.entry.take() else {
            return;
        };
        let t = &self.hop.time;
        let wall = t["startTime"].as_f64().unwrap();
        let date = time::OffsetDateTime::from_unix_timestamp_nanos((wall * 1e6) as i128)
            .ok()
            .and_then(|v| {
                v.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            });
        row["startedDateTime"] = json!(date);
        row["time"] = t["responseEnd"].clone();
        har::details(
            &mut row,
            &json!({"resourceType":"fetch","securityDetails":self.hop.security,
            "address":self.hop.addr.map(|a|a.ip().to_string()),"port":self.hop.addr.map(|a|a.port()),
            "timing":{"dnsStart":t["domainLookupStart"],"dnsEnd":t["domainLookupEnd"],
            "connectStart":t["connectStart"],"connectEnd":t["connectEnd"],"sslStart":t["secureConnectionStart"],
            "sslEnd":t["connectEnd"],"receiveHeadersEnd":t["responseStart"]}}),
        );
        let response = &mut row["response"];
        response["bodySize"] = json!(-1);
        if let Some(message) = failure {
            response["_failureText"] = json!(message)
        }
        if let Some((bytes, encoded)) = body {
            response["bodySize"] = json!(encoded);
            response["content"]["size"] = json!(bytes.len());
            response["content"]["compression"] = json!(bytes.len() as i64 - encoded as i64);
        }
        if let Some((journal, index)) = self.har {
            let mut har = journal.lock().unwrap();
            let mut entry = if self.trace.is_some() {
                row.clone()
            } else {
                row.take()
            };
            if har.options.content != HarContent::Omit
                && let Some((bytes, _)) = body
            {
                let content = &mut entry["response"]["content"];
                content["text"] = Value::String(STANDARD.encode(bytes));
                content["encoding"] = json!("base64");
            }
            if let Err(error) = har.add(entry) {
                har.error = Some(error)
            } else {
                har.order.push(index);
            }
        }
        if let Some(trace) = self.trace
            && let Some(c) = trace.lock().unwrap().chunk.as_mut()
        {
            row["_apiRequestRef"] = json!(self.reference);
            if let Some((bytes, _)) = body
                && let Some(file) = c.store(bytes, "resources", "bin")
            {
                row["response"]["content"]["_file"] = json!(file)
            }
            if let Some(post) = row["request"]
                .get_mut("postData")
                .and_then(Value::as_object_mut)
                && let Some(Value::String(data)) = post.remove("text")
            {
                let bytes = if post.remove("encoding").is_some_and(|v| v == "base64") {
                    STANDARD.decode(data).expect("internally encoded POST body")
                } else {
                    data.into_bytes()
                };
                if let Some(name) = c.store(&bytes, "resources", "bin") {
                    post.insert("_file".into(), json!(name));
                }
            }
            // Unlike a browser page, a request context has no DOM that
            // can reference an earlier chunk's response resources.
            row["_monotonicTime"] = json!((wall - c.wall as f64).max(0.));
            let data = super::network::line(row);
            if c.network.len() < 2048 && c.reserve(data.len()) {
                if let Some(writer) = &c.writer {
                    writer.network(data.clone())
                }
                c.network.push(data)
            } else {
                c.truncated = true
            }
        }
    }
}
impl Drop for Exchange<'_> {
    fn drop(&mut self) {
        if self.entry.is_some() {
            self.record(None, Some("Request interrupted"))
        }
    }
}

impl Recording {
    fn add(&mut self, row: Value) -> Result<()> {
        // Charge every captured representation, including a large
        // binary response that may later be deduplicated in the ZIP.
        let size = serde_json::to_vec(&row)?.len();
        self.bytes += size;
        ensure!(self.bytes <= super::LIMIT, "API archive exceeds 48 MiB");
        let entries = self.archive.manifest["log"]["entries"].as_array().unwrap();
        ensure!(entries.len() < 10000, "API archive has too many entries");
        self.archive
            .add(row, self.options.mode, self.options.content)?;
        if self.options.mode == HarMode::Minimal {
            // API clients expect the HAR timing and size fields to
            // remain present, with -1 for measurements left out.
            let item = self.archive.manifest["log"]["entries"]
                .as_array_mut()
                .unwrap()
                .last_mut()
                .unwrap();
            item["timings"] = json!({"receive":-1,"send":-1,"wait":-1});
            for key in ["request", "response"] {
                item[key]["cookies"] = json!([]);
                item[key]["bodySize"] = json!(-1);
                item[key]["headersSize"] = json!(-1);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_exchanges_keep_start_order_even_when_cancelled() -> Result<()> {
        let mut recorder = ApiTracing::default();
        let id = recorder.start_har(HarOptions::default())?;
        let url = Url::parse("https://example.test/first")?;
        let later = url.join("/later")?;
        let fields = HeaderMap::new();
        let names = Spellings::new();
        // Keep the first call and its exchange alive while recording
        // the second. A cancelled transfer still has an archive slot.
        {
            let mut first = recorder.begin(url.as_str(), &Value::Null, None);
            let _pending = first.exchange(&url, &Method::GET, &fields, &names, &[]);
            let mut next = recorder.begin(later.as_str(), &Value::Null, None);
            next.exchange(&later, &Method::GET, &fields, &names, &[])
                .record(None, Some("second finished first"));
        }
        let har = recorder.stop_har(id)?;
        let entries = &har.manifest["log"]["entries"];
        assert_eq!(entries[0]["request"]["url"], url.as_str());
        assert_eq!(
            entries[0]["response"]["_failureText"],
            "Request interrupted"
        );
        assert_eq!(entries[1]["request"]["url"], later.as_str());
        assert_eq!(
            entries[1]["response"]["_failureText"],
            "second finished first"
        );
        Ok(())
    }
}

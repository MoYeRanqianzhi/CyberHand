//! A browser trace may span several action chunks. A later snapshot can
//! still reference a stylesheet fetched by an earlier page, even after
//! its renderer has exited. Freeze only the completed prefix for an
//! export and share immutable body bytes across archive writers.
use super::{Chunk, LIMIT, Wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Journal {
    pub rows: Vec<Arc<[u8]>>,
    pub writer: Option<super::disk::Writer>,
    files: BTreeMap<String, (usize, Arc<[u8]>)>,
    pending: VecDeque<Pending>,
    used: usize,
    truncated: bool,
}

struct Pending {
    data: Value,
    ready: bool,
}

// The pump must never retain a closed context. A reply can only complete
// the request in the original journal, even after a name has been reused.
pub(in crate::browser) struct Read {
    journal: Weak<Mutex<Journal>>,
    index: usize,
}

impl Read {
    pub fn active(&self) -> bool {
        self.journal.strong_count() != 0
    }

    pub fn complete(self, result: &Value) {
        let Some(journal) = self.journal.upgrade() else {
            return;
        };
        let bytes = result["body"].as_str().and_then(|body| {
            if result["base64Encoded"] == true {
                STANDARD.decode(body).ok()
            } else {
                Some(body.as_bytes().to_vec())
            }
        });
        journal.lock().unwrap().complete(self.index, bytes)
    }
}

pub(super) fn line(data: Value) -> Arc<[u8]> {
    let mut bytes =
        serde_json::to_vec(&json!({"type":"resource-snapshot","snapshot":data})).unwrap();
    bytes.push(b'\n');
    bytes.into()
}

impl Journal {
    pub fn accepts(&self) -> bool {
        !self.truncated
    }

    pub fn add(
        journal: &Arc<Mutex<Self>>,
        mut data: Value,
        synthetic: Option<&str>,
    ) -> Option<Read> {
        let mut state = journal.lock().unwrap();
        let index = state.rows.len() + state.pending.len();
        // Reserve metadata before scheduling a read. Account separately
        // for the renderer bytes because Content-Length can be absent or
        // refer to a much smaller compressed representation.
        let cost = data.to_string().len() + 512;
        if index >= 2048 || state.used + cost > LIMIT {
            state.truncated = true;
            return None;
        }
        state.used += cost;
        if let Some(post) = data["request"]
            .get_mut("postData")
            .and_then(Value::as_object_mut)
            && let Some(Value::String(text)) = post.remove("text")
        {
            let bytes = if post.remove("encoding").is_some_and(|v| v == "base64") {
                STANDARD.decode(&text).ok()
            } else {
                Some(text.into_bytes())
            };
            if let Some(bytes) = bytes
                && let Some(name) = state.store(index, bytes)
            {
                post.insert("_file".into(), json!(name));
            }
        }
        let response = &data["response"];
        let read = response["status"].as_u64().is_some_and(|status| {
            !matches!(status, 0 | 204 | 205 | 301 | 302 | 303 | 304 | 307 | 308)
        }) && response["bodySize"].as_u64().is_none_or(|n| n <= 8 << 20)
            && data["request"]["method"] != "HEAD";
        state.pending.push_back(Pending { data, ready: !read });
        if !read {
            state.flush();
            return None;
        }
        if let Some(body) = synthetic {
            state.complete(index, STANDARD.decode(body).ok());
            return None;
        }
        Some(Read {
            journal: Arc::downgrade(journal),
            index,
        })
    }

    fn store(&mut self, index: usize, bytes: Vec<u8>) -> Option<String> {
        let name = format!("resources/{:x}.bin", Sha256::digest(&bytes));
        if let Some((first, _)) = self.files.get_mut(&name) {
            *first = (*first).min(index);
        } else {
            let cost = bytes.len() + name.len() + 160;
            if self.used + cost > LIMIT {
                self.truncated = true;
                return None;
            }
            self.used += cost;
            let data: Arc<[u8]> = bytes.into();
            if let Some(writer) = &self.writer {
                writer.resource(&name, data.clone())
            }
            self.files.insert(name.clone(), (index, data));
        }
        Some(name)
    }

    fn complete(&mut self, index: usize, bytes: Option<Vec<u8>>) {
        let Some(pos) = index.checked_sub(self.rows.len()) else {
            return;
        };
        if self.pending.get(pos).is_none_or(|r| r.ready) {
            return;
        }
        let body = bytes.and_then(|bytes| {
            let size = bytes.len();
            self.store(index, bytes).map(|name| (size, name))
        });
        let r = &mut self.pending[pos];
        let content = &mut r.data["response"]["content"];
        if let Some((size, file)) = body {
            content["_file"] = json!(file);
            content["size"] = json!(size);
        } else {
            content["_error"] = json!("response body unavailable");
        }
        r.ready = true;
        self.flush();
    }

    fn flush(&mut self) {
        // Replies can arrive out of order. Keep the original sequence
        // even when the second renderer answered first.
        while self.pending.front().is_some_and(|r| r.ready) {
            let data = line(self.pending.pop_front().unwrap().data);
            if let Some(writer) = &self.writer {
                writer.network(data.clone())
            }
            self.rows.push(data);
        }
    }
}

pub(super) struct Snapshot {
    journal: Arc<Mutex<Journal>>,
    end: usize,
}

impl Snapshot {
    pub fn new(journal: &Arc<Mutex<Journal>>) -> Self {
        let state = journal.lock().unwrap();
        Self {
            journal: journal.clone(),
            end: state.rows.len() + state.pending.len(),
        }
    }

    pub async fn collect(self, wire: &Wire, chunk: &mut Chunk) {
        // Wait only for reads requested by this cutoff. A busy page
        // continuing to stream after stopChunk cannot extend this wait.
        let wait =
            wire.wait(|_| (self.journal.lock().unwrap().rows.len() >= self.end).then_some(()));
        let _ = tokio::time::timeout(Duration::from_secs(8), wait).await;
        let mut state = self.journal.lock().unwrap();
        while state.rows.len() < self.end {
            let index = state.rows.len();
            state.complete(index, None);
            state.truncated = true;
        }
        chunk.truncated |= state.truncated;
        chunk.network.extend_from_slice(&state.rows[..self.end]);
        for (name, (first, data)) in &state.files {
            if *first < self.end {
                chunk.resources.insert(name.clone(), data.clone());
            }
        }
    }
}

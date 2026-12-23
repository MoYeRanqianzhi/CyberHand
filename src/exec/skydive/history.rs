//! Provider-owned Skydive state. A desktop task and an agent conversation
//! have distinct journals. Neither journal is a source of replayable
//! items for this protocol. All records originate at the same RTC peer,
//! including opaque attachments, and are never interpreted as commands.
use super::{RTCDataChannel, memory, send};
use crate::session::{Session, SessionWriter};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cyberhand_model_api::Client;
use flate2::{Compression, write::GzEncoder};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, io::Write, path::PathBuf, sync::Weak, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use uuid::Uuid;

const CHUNK: usize = 42 * 1024;
const MAX_BLOB: usize = 8 << 20;
const MAX_UPDATE: usize = 7 << 20;
const MAX_ROWS: i64 = 16_384;
const RECENT: i64 = 128;
const MAX_ITEMS: i64 = 10_000;
const RETENTION_DAYS: u64 = 30;
const PAGE: i64 = 200;
const PAGE_CHUNK: usize = 32 * 1024;

pub(super) struct History {
    path: PathBuf,
    lease: Weak<SessionWriter>,
    db: Option<Connection>,
    revision: u64,
    origin: u64,
    paged: Option<u64>,
    session: Value,
    fragments: Fragments,
    transfers: HashMap<String, String>,
}

fn id(v: &Value) -> Result<String> {
    match v {
        Value::String(s) if !s.is_empty() && s.len() <= 256 => Ok(s.clone()),
        Value::Number(n) if n.is_u64() || n.is_i64() => Ok(n.to_string()),
        _ => bail!("invalid Skydive history identifier"),
    }
}

impl History {
    pub fn new(
        journal: &Session,
        profile: &str,
        client: &Client,
        login_partition: Option<[u8; 16]>,
    ) -> Result<Self> {
        // Rotating an OAuth token preserves the grant's local partition.
        // A new interactive sign-in or a different fixed key starts fresh.
        // The per-journal digest is a local partition identifier, never a
        // bearer token, wire session ID or item in the conversation log.
        let mut scope = Sha256::new();
        for part in [
            &journal.id,
            profile,
            client.model(),
            client.endpoint().as_str(),
        ] {
            scope.update((part.len() as u64).to_le_bytes());
            scope.update(part.as_bytes());
        }
        if let Some(partition) = login_partition {
            scope.update(b"oauth\0");
            scope.update(partition);
        } else if let Some(key) = client.headers(&journal.id)?.get("authorization") {
            scope.update(key.as_bytes());
        }
        let path = journal
            .log_path()
            .with_extension(format!("skydive-{:x}.sqlite", scope.finalize()));
        Ok(Self {
            path,
            lease: journal.writer_lease(),
            db: None,
            revision: 0,
            origin: 0,
            paged: None,
            session: json!({"id":Uuid::new_v4().to_string(),"number":1,"resume":false,
                "retention_days":RETENTION_DAYS,"remaining_items":MAX_ITEMS}),
            fragments: Fragments::default(),
            transfers: HashMap::new(),
        })
    }

    // Only the ordered history consumer schedules database work. Keep
    // disk I/O and potentially large serializations off the media loop.
    // A detached worker cannot acquire a replacement journal's lease or
    // commit a partial mutation after the awaiting future disappears.
    async fn transact<T: Send + 'static>(
        &mut self,
        job: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let lease = self.lease.clone();
        let path = self.path.clone();
        let existing = self.db.take();
        let (permit, guard) = oneshot::channel::<()>();
        let (db, result) = tokio::task::spawn_blocking(move || -> Result<_> {
            let _lock = lease.upgrade().context("Skydive history closed")?;
            ensure!(!permit.is_closed(), "Skydive history cancelled");
            let mut db = match existing {
                Some(db) => db,
                None => {
                    let db = memory::database(&path, (MAX_BLOB + 2048) as i32)?;
                    db.execute_batch(
                        "PRAGMA page_size=4096;
                        PRAGMA max_page_count=16384;
                        PRAGMA foreign_keys=ON;
                        PRAGMA secure_delete=ON;
                        PRAGMA temp_store=MEMORY;
                        CREATE TEMP TABLE pages(
                            slot INTEGER NOT NULL, position INTEGER NOT NULL, item TEXT NOT NULL,
                            created REAL, expires REAL, prior TEXT,
                            PRIMARY KEY(slot,position), UNIQUE(item,slot)
                        ) STRICT;
                        CREATE TABLE IF NOT EXISTS checkpoint(
                            slot INTEGER PRIMARY KEY CHECK(slot=1), revision INTEGER NOT NULL,
                            last_update TEXT NOT NULL, next_task INTEGER, history TEXT NOT NULL,
                            digest BLOB NOT NULL
                        ) STRICT;
                        CREATE TABLE IF NOT EXISTS receipts(
                            revision INTEGER PRIMARY KEY, update_id TEXT NOT NULL UNIQUE,
                            digest BLOB NOT NULL
                        ) STRICT;
                        CREATE TABLE IF NOT EXISTS records(
                            kind TEXT NOT NULL,id TEXT NOT NULL,body TEXT NOT NULL,UNIQUE(kind,id)
                        ) STRICT;
                        CREATE TEMP VIEW dates AS
                            WITH stamps AS (
                                SELECT id, json_extract(body,'$.created') AS start,
                                       json_extract(body,'$.expires_at') AS end
                                FROM records WHERE kind='items'
                            )
                            SELECT id,
                                CASE WHEN instr(start,'-')>1 THEN unixepoch(start,'subsec')
                                     WHEN CAST(start AS REAL)>100000000000 THEN CAST(start AS REAL)/1000
                                     ELSE CAST(start AS REAL) END AS created,
                                CASE WHEN instr(end,'-')>1 THEN unixepoch(end,'subsec')
                                     WHEN CAST(end AS REAL)>100000000000 THEN CAST(end AS REAL)/1000
                                     ELSE CAST(end AS REAL) END AS expires
                            FROM stamps;
                        CREATE TABLE IF NOT EXISTS attachments(
                            id TEXT PRIMARY KEY, bytes INTEGER NOT NULL, body BLOB
                        ) STRICT;
                        CREATE TABLE IF NOT EXISTS links(
                            item TEXT NOT NULL,attachment TEXT NOT NULL REFERENCES attachments(id),
                            PRIMARY KEY(item,attachment)
                        ) STRICT;",
                    )?;
                    db
                }
            };
            let tx = db.transaction()?;
            let output = job(&tx)?;
            ensure!(!permit.is_closed(), "Skydive history cancelled");
            tx.commit()?;
            Ok((db, output))
        })
        .await??;
        drop(guard);
        self.db = Some(db);
        Ok(result)
    }

    pub async fn bootstrap(&mut self, session: &mut Value) -> Result<()> {
        // Do not create a database for peers that never send state.
        if self.path.try_exists()?
            && let Some((snapshot, history)) = self.transact(snapshot).await?
        {
            self.revision = snapshot["revision"]
                .as_u64()
                .context("missing Skydive revision")?;
            self.origin = self.revision;
            self.session = history;
            session["state_checkpoint"] =
                json!({"revision":self.revision,"last_update_id":snapshot["last_update_id"]});
            session["state_snapshot"] = snapshot;
        } else {
            session["state_snapshot"] = json!({"version":1,"revision":0,
                "next_task_id":1,"tasks":[],"files":[],"items":[]});
        }
        session["history"] = self.session.clone();
        Ok(())
    }

    pub fn validate(&mut self, created: &Value) -> Result<()> {
        if let Some(revision) = created.get("state_revision").filter(|v| !v.is_null()) {
            ensure!(
                revision.as_u64() == Some(self.revision),
                "Skydive state revision differs from local history"
            );
        }
        if let Some(meta) = created.get("history").filter(|v| !v.is_null()) {
            if let Some(value) = meta.get("id") {
                let assigned = id(value)?;
                ensure!(
                    self.session["id"] == assigned,
                    "Skydive history identity changed"
                );
            }
            if let Some(days) = meta["retention_days"].as_u64() {
                self.session["retention_days"] = json!(days.min(RETENTION_DAYS));
            }
            for key in ["number", "last_item_sequence"] {
                if let Some(n) = meta[key].as_u64() {
                    self.session[key] = json!(n);
                }
            }
        }
        Ok(())
    }

    // Transfer IDs belong to one connection. Request unfinished blobs
    // again only after the peer accepts the checkpoint on the new one.
    async fn resume(&mut self, dc: &RTCDataChannel) -> Result<()> {
        if self.revision != 0 {
            let history = self.session.clone();
            let (last, missing) = self
                .transact(move |db| {
                    prune(db, &history)?;
                    Ok((
                        checkpoint(db)?.context("missing Skydive checkpoint")?.1,
                        missing(db)?,
                    ))
                })
                .await?;
            self.request(dc, &last, missing).await?;
        }
        Ok(())
    }

    async fn request(
        &mut self,
        dc: &RTCDataChannel,
        name: &str,
        missing: Vec<String>,
    ) -> Result<()> {
        // Discard the partial transfer when the last record referencing
        // the attachment expires or is removed by a newer update.
        self.transfers.retain(|transfer, item| {
            let keep = missing.contains(item);
            if !keep {
                self.fragments.discard(transfer);
            }
            keep
        });
        for attachment in missing {
            if self.transfers.values().any(|item| *item == attachment) {
                continue;
            }
            let transfer = Uuid::new_v4().to_string();
            send(
                dc,
                json!({"type":"memory.attachment.request","transfer_id":transfer,
                "attachment_id":attachment,"update_id":name}),
            )
            .await?;
            self.transfers.insert(transfer, attachment);
        }
        Ok(())
    }

    // An empty archive may be asked for its first page immediately before
    // the first update. Keep the ordered consumer available for that update
    // and bound the wait independently of unrelated incoming events.
    pub async fn serve(
        &mut self,
        dc: &RTCDataChannel,
        requests: &mut mpsc::Receiver<Value>,
    ) -> Result<()> {
        self.resume(dc).await?;
        let mut pending: Option<(Instant, Value)> = None;
        loop {
            let event = tokio::select! {
                biased;
                _ = async { tokio::time::sleep_until(pending.as_ref().unwrap().0).await }, if pending.is_some() => {
                    self.history_page(&pending.take().unwrap().1, dc).await?;
                    continue;
                }
                event = requests.recv() => event,
            };
            let Some(event) = event else {
                return Ok(());
            };
            if self.revision == 0 && event["type"] == "memory.history.request" {
                ensure!(
                    pending.is_none(),
                    "duplicate initial Skydive history request"
                );
                pending = Some((Instant::now() + Duration::from_secs(3), event));
                continue;
            }
            self.handle(event, dc).await?;
            if self.revision != 0
                && let Some((_, event)) = pending.take()
            {
                self.history_page(&event, dc).await?;
            }
        }
    }

    // Slot zero represents the revision offered during signaling. Slot
    // one represents the latest page-zero request for the live archive.
    // Later pages use that exact selection even if an update intervenes.
    async fn history_page(&mut self, request: &Value, dc: &RTCDataChannel) -> Result<()> {
        let index = request["page_index"]
            .as_u64()
            .context("missing history page")?;
        let revision = request["origin_revision"]
            .as_u64()
            .context("missing history revision")?;
        let binary = match request.get("stream") {
            None | Some(Value::Null) => false,
            Some(v) if v == "json" => false,
            Some(v) if v == "gzip-binary-v1" => true,
            _ => bail!("unsupported Skydive history stream"),
        };
        let original = revision != 0 && revision == self.origin;
        let begin = index == 0 || self.paged.is_none();
        let current = revision == self.revision || (revision == 0 && self.origin == 0);
        if index > (MAX_ITEMS / PAGE) as u64
            || (begin && !original && !current)
            || (!begin && self.paged != Some(revision))
        {
            return send(
                dc,
                json!({"type":"memory.history.unavailable",
                "origin_revision":revision, "page_index":index}),
            )
            .await;
        }
        let history = self.session.clone();
        let slot = i64::from(!original);
        let data = self
            .transact(move |db| {
                prune(db, &history)?;
                if begin && !original {
                    pin(db, slot)?;
                }
                page(db, slot, index as i64, binary)
            })
            .await?;
        self.paged = Some(revision);
        let count = data.len().div_ceil(PAGE_CHUNK);
        for (part, bytes) in data.chunks(PAGE_CHUNK).enumerate() {
            if binary {
                // The binary envelope uses network byte order. Only the
                // array is compressed, once for the entire page.
                let mut frame = Vec::with_capacity(24 + bytes.len());
                frame.extend_from_slice(&revision.to_be_bytes());
                frame.extend_from_slice(&index.to_be_bytes());
                frame.extend_from_slice(&(part as u32).to_be_bytes());
                frame.extend_from_slice(&(count as u32).to_be_bytes());
                frame.extend_from_slice(bytes);
                timeout(Duration::from_secs(15), dc.send(frame.as_slice().into()))
                    .await
                    .context("Skydive history send timed out")??;
            } else {
                send(
                    dc,
                    json!({"type":"memory.history.page",
                    "origin_revision":revision, "page_index":index,
                    "chunk_index":part,"chunk_count":count,"data":STANDARD.encode(bytes)}),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn handle(&mut self, mut v: Value, dc: &RTCDataChannel) -> Result<()> {
        match v["type"].as_str() {
            Some("memory.update" | "memory.update.chunk") => {
                let (name, data) = match (
                    v["type"].as_str(),
                    v["update"].is_null(),
                    v["chunk"].is_null(),
                ) {
                    (Some("memory.update"), false, true) => {
                        ensure!(
                            self.fragments.next_update.is_none(),
                            "incomplete Skydive update"
                        );
                        (id(&v["update"]["update_id"])?, None)
                    }
                    (Some("memory.update.chunk"), true, false) => {
                        let chunk = &v["chunk"];
                        let name = id(&chunk["update_id"])?;
                        let Some(bytes) = self.fragments.update(&name, chunk)? else {
                            return Ok(());
                        };
                        (name, Some(bytes))
                    }
                    _ => bail!("ambiguous Skydive update"),
                };
                let history = self.session.clone();
                let expected = name.clone();
                let (revision, missing, sequence) = self
                    .transact(move |db| {
                        let update = match data {
                            Some(bytes) => {
                                let mut payload: Value = serde_json::from_slice(&bytes)
                                    .context("invalid Skydive update")?;
                                match payload.get_mut("update") {
                                    Some(nested) => nested.take(),
                                    None => payload,
                                }
                            }
                            None => v["update"].take(),
                        };
                        ensure!(
                            id(&update["update_id"])? == expected,
                            "Skydive update ID changed"
                        );
                        apply(db, update, history)
                    })
                    .await?;
                // The transaction must be durable before the peer can
                // discard its copy. A retry acknowledges the original
                // revision without rewinding the current connection.
                self.revision = self.revision.max(revision);
                if let Some(sequence) = sequence {
                    self.session["last_item_sequence"] = json!(sequence);
                }
                send(
                    dc,
                    json!({"type":"memory.updated","update_id":name,
                    "outcome":"committed","revision":revision}),
                )
                .await?;
                self.request(dc, &name, missing).await?;
            }
            Some("memory.history.request") => self.history_page(&v, dc).await?,
            Some("memory.attachment.request") => {
                let transfer = id(&v["transfer_id"])?;
                let attachment = id(&v["attachment_id"])?;
                let key = attachment.clone();
                let history = self.session.clone();
                let bytes = self
                    .transact(move |db| {
                        prune(db, &history)?;
                        Ok(db
                            .query_row(
                                "SELECT body FROM attachments WHERE id=? AND body IS NOT NULL",
                                [key],
                                |r| r.get::<_, Vec<u8>>(0),
                            )
                            .optional()?)
                    })
                    .await?;
                let mut header = json!({"transfer_id":transfer,"attachment_id":attachment});
                if let Some(data) = bytes {
                    header["type"] = json!("memory.attachment.chunk");
                    send_chunks(dc, header, &data).await?;
                } else {
                    header["type"] = json!("memory.attachment.unavailable");
                    send(dc, header).await?;
                }
            }
            Some("memory.attachment.chunk" | "memory.attachment.unavailable") => {
                let transfer = id(&v["transfer_id"])?;
                let attachment = id(&v["attachment_id"])?;
                if self.transfers.get(&transfer) != Some(&attachment) {
                    return Ok(());
                }
                if v["type"] == "memory.attachment.unavailable" {
                    self.fragments.discard(&transfer);
                } else {
                    let Some(data) = self.fragments.push(&transfer, &v)? else {
                        return Ok(());
                    };
                    let history = self.session.clone();
                    self.transact(move |db| {
                        prune(db, &history)?;
                        // A last chunk may arrive after pruning the item.
                        // An unreferenced attachment must not be revived.
                        let expected: Option<i64> = db
                            .query_row(
                                "SELECT bytes FROM attachments WHERE id=? AND body IS NULL",
                                [&attachment],
                                |r| r.get(0),
                            )
                            .optional()?;
                        if let Some(expected) = expected {
                            ensure!(
                                expected == 0 || expected == data.len() as i64,
                                "Skydive attachment size changed"
                            );
                            db.execute(
                                "UPDATE attachments SET body=? WHERE id=?",
                                params![data, attachment],
                            )?;
                        }
                        Ok(())
                    })
                    .await?;
                }
                self.transfers.remove(&transfer);
            }
            _ => (),
        }
        Ok(())
    }
}

type Checkpoint = (i64, String, Option<i64>, String);
fn checkpoint(db: &Connection) -> Result<Option<Checkpoint>> {
    Ok(db
        .query_row(
            "SELECT revision,last_update,next_task,history FROM checkpoint WHERE slot=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?)
}

// The dates view normalizes Unix seconds, milliseconds and ISO strings.
// Each pinned position keeps its own deadlines. Replacing a record with
// the same ID cannot extend the lifetime of an earlier page's contents.
fn prune(db: &Connection, history: &Value) -> Result<()> {
    let days = history["retention_days"]
        .as_u64()
        .unwrap_or(RETENTION_DAYS)
        .min(RETENTION_DAYS);
    let now: f64 = db.query_row("SELECT unixepoch('subsec')", [], |r| r.get(0))?;
    let cutoff = now - (days * 86400) as f64;
    db.execute(
        "DELETE FROM records WHERE kind='items' AND id IN
            (SELECT id FROM dates WHERE expires<=?1 OR created<=?2)",
        params![now, cutoff],
    )?;
    db.execute(
        "DELETE FROM pages WHERE expires<=?1 OR created<=?2
            OR (prior IS NULL AND item NOT IN (SELECT id FROM records WHERE kind='items'))",
        params![now, cutoff],
    )?;
    db.execute_batch(
        "DELETE FROM links WHERE item NOT IN (SELECT id FROM records WHERE kind='items');
        DELETE FROM attachments WHERE id NOT IN (SELECT attachment FROM links);",
    )?;
    Ok(())
}

fn rows(db: &Connection, kind: &str) -> Result<Vec<Value>> {
    let mut statement = db.prepare("SELECT body FROM records WHERE kind=? ORDER BY rowid")?;
    statement
        .query_map([kind], |r| r.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

// A connection pins at most the original and the currently requested
// ordering. Keep IDs only until a mutation would change a pinned item.
// Both views disappear with the SQLite connection. A pruned, expired
// item must never be replaced by a different record at the same offset.
fn pin(db: &Connection, slot: i64) -> Result<()> {
    db.execute("DELETE FROM pages WHERE slot=?", [slot])?;
    db.execute(
        "INSERT INTO pages(slot,position,item,created,expires)
         SELECT ?1, ROW_NUMBER() OVER (ORDER BY created DESC, id ASC) - 1,
                id, created, expires FROM dates",
        [slot],
    )?;
    Ok(())
}

fn retain_item(db: &Connection, item: &str) -> Result<()> {
    db.execute(
        "UPDATE pages SET prior=(SELECT body FROM records WHERE kind='items' AND id=?1)
         WHERE item=?1 AND prior IS NULL",
        [item],
    )?;
    Ok(())
}

// Records were validated and serialized on insertion. Stream those
// bytes directly through the encoder on the database worker. In particular,
// a large page never becomes a second tree of serde_json values.
fn page(db: &Connection, slot: i64, index: i64, binary: bool) -> Result<Vec<u8>> {
    let write = |out: &mut dyn Write| -> Result<()> {
        let mut stmt = db.prepare(
            "SELECT COALESCE(p.prior,r.body)
             FROM pages p LEFT JOIN records r ON r.kind='items' AND r.id=p.item
             WHERE p.slot=?1 AND p.position>=?2 AND p.position<?3
               AND (p.prior IS NOT NULL OR r.body IS NOT NULL)
             ORDER BY p.position",
        )?;
        let offset = index * PAGE;
        let mut rows = stmt.query(params![slot, offset, offset + PAGE])?;
        out.write_all(b"[")?;
        let mut first = true;
        while let Some(row) = rows.next()? {
            if !first {
                out.write_all(b",")?;
            }
            first = false;
            out.write_all(row.get_ref(0)?.as_str()?.as_bytes())?;
        }
        out.write_all(b"]")?;
        Ok(())
    };
    if binary {
        let mut stream = GzEncoder::new(Vec::new(), Compression::fast());
        write(&mut stream)?;
        Ok(stream.finish()?)
    } else {
        let mut bytes = Vec::new();
        write(&mut bytes)?;
        Ok(bytes)
    }
}

fn snapshot(db: &Connection) -> Result<Option<(Value, Value)>> {
    let Some((revision, last, next, meta)) = checkpoint(db)? else {
        return Ok(None);
    };
    let mut history: Value = serde_json::from_str(&meta)?;
    ensure!(history.is_object(), "invalid Skydive history metadata");
    prune(db, &history)?;
    let tasks = rows(db, "tasks")?;
    let files = rows(db, "files")?;
    // Only live work retains a stream ID. Completed tasks and their
    // revision remain available as context for a fresh conversation.
    let resume = tasks
        .iter()
        .any(|task| matches!(task["state"].as_str(), Some("active" | "queued")));
    if !resume {
        history["id"] = json!(Uuid::new_v4().to_string());
        if let Some(object) = history.as_object_mut() {
            object.remove("last_item_sequence");
        }
    }
    history["resume"] = json!(resume);
    history["number"] = json!(
        history["number"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(1)
            .context("Skydive history exhausted")?
    );
    pin(db, 0)?;
    let total: i64 = db.query_row("SELECT COUNT(*) FROM pages WHERE slot=0", [], |r| r.get(0))?;
    history["remaining_items"] = json!(MAX_ITEMS.saturating_sub(total));
    // Leave item contents for explicit page requests. A failed handshake
    // does not commit a speculative identity or advance the call number.
    let mut snapshot = json!({"version":1,"revision":revision,"last_update_id":last,
        "next_task_id":next.unwrap_or(1),"items":[]});
    snapshot["files"] = Value::Array(files);
    snapshot["tasks"] = Value::Array(tasks);
    Ok(Some((snapshot, history)))
}

fn array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    match v.get(key) {
        Some(Value::Array(values)) => Ok(values),
        None => Ok(&[]),
        _ => bail!("invalid Skydive history collection"),
    }
}

fn apply(
    db: &Connection,
    update: Value,
    mut history: Value,
) -> Result<(u64, Vec<String>, Option<u64>)> {
    let name = id(&update["update_id"])?;
    let base = update["base_revision"]
        .as_i64()
        .filter(|n| *n >= 0)
        .context("missing Skydive base revision")?;
    let (current, _, next, _) = checkpoint(db)?.unwrap_or_default();
    let digest = Sha256::digest(serde_json::to_vec(&update)?);
    // A delayed retry may arrive after newer updates have committed or
    // after a reconnect. Keep only digests and revision numbers, never
    // copies of deleted records or attachments.
    let previous: Option<(i64, Vec<u8>)> = db
        .query_row(
            "SELECT revision,digest FROM checkpoint WHERE last_update=?1
         UNION ALL SELECT revision,digest FROM receipts WHERE update_id=?1",
            [&name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((revision, saved)) = previous {
        ensure!(
            base.checked_add(1) == Some(revision) && saved == digest[..],
            "conflicting Skydive replay"
        );
        prune(db, &history)?;
        return Ok((revision as u64, missing(db)?, None));
    }
    let sequence = update
        .get("last_item_sequence")
        .filter(|s| !s.is_null())
        .map(|s| s.as_u64().context("invalid Skydive item sequence"))
        .transpose()?;
    if let Some(value) = sequence {
        history["last_item_sequence"] = json!(value);
    }
    ensure!(base == current, "out-of-order Skydive state revision");
    // Acknowledging an unknown mutation would let the peer discard
    // information that was never persisted.
    for field in update.as_object().context("invalid Skydive update")?.keys() {
        if field.starts_with("upsert_") || field.starts_with("delete_") {
            ensure!(
                matches!(
                    field.as_str(),
                    "upsert_tasks"
                        | "upsert_files"
                        | "upsert_items"
                        | "delete_task_ids"
                        | "delete_file_ids"
                        | "delete_item_ids"
                ),
                "unknown Skydive record collection"
            );
        }
    }
    let revision = current.checked_add(1).context("Skydive state exhausted")?;
    let mut next = next.unwrap_or(1);
    for (kind, deletions, upserts) in [
        ("tasks", "delete_task_ids", "upsert_tasks"),
        ("files", "delete_file_ids", "upsert_files"),
        ("items", "delete_item_ids", "upsert_items"),
    ] {
        for remove in array(&update, deletions)? {
            let key = id(remove)?;
            if kind == "items" {
                retain_item(db, &key)?;
            }
            db.execute(
                "DELETE FROM records WHERE kind=? AND id=?",
                params![kind, key],
            )?;
        }
        for value in array(&update, upserts)? {
            let key = id(&value["id"])?;
            let body = serde_json::to_string(value)?;
            ensure!(body.len() <= 1 << 20, "Skydive record too large");
            if kind == "items" {
                retain_item(db, &key)?;
            } else if kind == "tasks"
                && let Ok(task) = key.parse::<i64>()
            {
                next = next.max(task.checked_add(1).context("Skydive task IDs exhausted")?);
            }
            db.execute(
                "INSERT INTO records(kind,id,body) VALUES(?,?,?)
                    ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body",
                params![kind, key, body],
            )?;
            if kind != "items" {
                continue;
            }
            db.execute("DELETE FROM links WHERE item=?", [&key])?;
            for attachment in array(value, "attachments")? {
                let blob = id(&attachment["id"])?;
                let bytes = attachment
                    .get("byte_count")
                    .map(|n| n.as_u64().context("invalid attachment size"))
                    .transpose()?
                    .unwrap_or(0);
                ensure!(bytes <= MAX_BLOB as u64, "Skydive attachment too large");
                // Only immutable IDs are reusable. Never relabel old
                // bytes with a new size or accept a path as a file.
                ensure!(db.execute("INSERT INTO attachments(id,bytes) VALUES(?,?)
                        ON CONFLICT(id) DO UPDATE SET bytes=excluded.bytes WHERE bytes=excluded.bytes",
                        params![blob,bytes as i64])?==1,"conflicting Skydive attachment");
                db.execute(
                    "INSERT INTO links(item,attachment) VALUES(?,?)",
                    params![key, blob],
                )?;
            }
        }
    }
    prune(db, &history)?;
    let (count, items, bulk, metadata): (i64, i64, i64, i64) = db.query_row(
        "SELECT COUNT(*),COUNT(*) FILTER (WHERE kind='items'),COALESCE(SUM(length(CAST(body AS BLOB))),0),
          COALESCE(SUM(length(CAST(body AS BLOB))) FILTER (WHERE kind!='items'),0) FROM records",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    ensure!(
        count <= MAX_ROWS && items <= MAX_ITEMS && bulk <= 32 << 20 && metadata <= 6 << 20,
        "Skydive history is full"
    );
    let next = update
        .get("next_task_id")
        .filter(|n| !n.is_null())
        .map(|v| {
            v.as_i64()
                .filter(|n| *n >= 0)
                .context("invalid next Skydive task")
        })
        .transpose()?
        .map_or(next, |n| next.max(n));
    db.execute(
        "INSERT INTO receipts(revision,update_id,digest)
            SELECT revision,last_update,digest FROM checkpoint WHERE slot=1",
        [],
    )?;
    db.execute(
        "DELETE FROM receipts WHERE revision <= ?",
        [revision - RECENT],
    )?;
    db.execute(
        "INSERT OR REPLACE INTO checkpoint(slot,revision,last_update,next_task,history,digest)
            VALUES(1,?,?,?,?,?)",
        params![revision, name, next, history.to_string(), &digest[..]],
    )?;
    Ok((revision as u64, missing(db)?, sequence))
}

fn missing(db: &Connection) -> Result<Vec<String>> {
    let mut missing = db.prepare("SELECT id FROM attachments WHERE body IS NULL LIMIT 129")?;
    let missing = missing
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    ensure!(missing.len() <= 128, "too many pending Skydive attachments");
    Ok(missing)
}

// Split decoded bytes. Each part is independently valid base64 and the
// outer JSON (including the event ID) must still fit a single SCTP message.
async fn send_chunks(dc: &RTCDataChannel, mut header: Value, bytes: &[u8]) -> Result<()> {
    header["count"] = json!(bytes.len().div_ceil(CHUNK));
    for (index, part) in bytes.chunks(CHUNK).enumerate() {
        header["index"] = json!(index);
        header["data"] = json!(STANDARD.encode(part));
        send(dc, header.clone()).await?;
    }
    Ok(())
}

#[derive(Default)]
struct Fragments {
    partial: HashMap<String, Vec<Option<Vec<u8>>>>,
    bytes: usize,
    next_update: Option<(String, u64)>,
}

impl Fragments {
    // Mutations share a single revision chain on an ordered channel.
    // Attachments have separate transfer IDs and may arrive in parallel.
    fn update(&mut self, name: &str, packet: &Value) -> Result<Option<Vec<u8>>> {
        let index = packet["index"]
            .as_u64()
            .context("missing Skydive chunk index")?;
        ensure!(
            match &self.next_update {
                None => index == 0,
                Some((pending, next)) => name == pending && index == *next,
            },
            "out-of-order Skydive update chunk"
        );
        let data = self.push(&format!("update/{name}"), packet)?;
        if let Some(bytes) = &data {
            ensure!(bytes.len() <= MAX_UPDATE, "Skydive update too large");
            self.next_update = None;
        } else {
            self.next_update = Some((name.to_owned(), index + 1));
        }
        Ok(data)
    }

    fn discard(&mut self, key: &str) {
        if let Some(parts) = self.partial.remove(key) {
            self.bytes -= parts.iter().flatten().map(Vec::len).sum::<usize>();
        }
    }

    fn push(&mut self, key: &str, packet: &Value) -> Result<Option<Vec<u8>>> {
        let count = packet["count"]
            .as_u64()
            .filter(|n| (1..=1024).contains(n))
            .context("invalid Skydive chunk count")?;
        let index = packet["index"]
            .as_u64()
            .filter(|n| *n < count)
            .context("invalid Skydive chunk index")? as usize;
        let part = STANDARD.decode(packet["data"].as_str().context("missing Skydive chunk")?)?;
        ensure!(
            !part.is_empty() && (self.partial.contains_key(key) || self.partial.len() < 16),
            "invalid Skydive transfer"
        );
        let parts = self
            .partial
            .entry(key.to_owned())
            .or_insert_with(|| vec![None; count as usize]);
        ensure!(parts.len() == count as usize, "Skydive chunk count changed");
        if let Some(previous) = &parts[index] {
            ensure!(*previous == part, "conflicting Skydive chunk");
            return Ok(None);
        }
        self.bytes += part.len();
        ensure!(
            self.bytes <= MAX_BLOB * 2,
            "pending Skydive transfers too large"
        );
        parts[index] = Some(part);
        if parts.iter().any(Option::is_none) {
            return Ok(None);
        }
        let len = parts.iter().flatten().map(Vec::len).sum::<usize>();
        ensure!(len <= MAX_BLOB, "Skydive transfer too large");
        let mut data = Vec::with_capacity(len);
        for part in self.partial.remove(key).unwrap().into_iter().flatten() {
            data.extend_from_slice(&part);
        }
        self.bytes -= len;
        Ok(Some(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_fragments_are_ordered_even_when_attachments_are_interleaved() -> Result<()> {
        let mut parts = Fragments::default();
        let first = json!({"count":2,"index":0,"data":"YQ=="});
        let last = json!({"count":2,"index":1,"data":"Yg=="});
        assert!(parts.update("u", &last).is_err());
        assert!(parts.update("u", &first)?.is_none());
        assert!(parts.update("u", &first).is_err());
        assert!(parts.update("v", &last).is_err());
        assert!(parts.push("attachment", &last)?.is_none());
        assert_eq!(parts.update("u", &last)?.unwrap(), b"ab");
        assert_eq!(parts.push("attachment", &first)?.unwrap(), b"ab");
        assert_eq!(parts.bytes, 0);
        assert!(parts.next_update.is_none());
        Ok(())
    }

    #[test]
    fn malformed_and_conflicting_fragments_cannot_allocate_or_replace_a_transfer() -> Result<()> {
        let mut fragments = Fragments::default();
        let mut chunk = json!({"index":0,"count":999999,"data":"YQ=="});
        assert!(fragments.push("one", &chunk).is_err());
        assert!(fragments.partial.is_empty());
        chunk["count"] = json!(2);
        assert!(fragments.push("one", &chunk)?.is_none());
        chunk["data"] = json!("Yg==");
        assert!(fragments.push("one", &chunk).is_err());
        chunk["index"] = json!(1);
        assert_eq!(fragments.push("one", &chunk)?.as_deref(), Some(&b"ab"[..]));
        assert_eq!(fragments.bytes, 0);
        Ok(())
    }

    #[tokio::test]
    async fn rotating_the_grant_preserves_history_only_until_a_new_login() -> Result<()> {
        use crate::config::{Config, Route};
        let home = tempfile::tempdir()?;
        let root = home.path();
        std::fs::write(
            root.join("models.json"),
            r#"{"providers":{"lab":{"models":[{
            "id":"work", "type":"skydive", "skydive_url":"https://server.invalid/rtc",
            "input":["text","live_video","live_audio"],"output":["text","live_audio"]
        }]}}}"#,
        )?;
        let cfg = Config::read(root)?;
        let session = Session::open(root, None, false, String::new(), String::new())?;
        let history = |key: &str, partition| {
            let client =
                Client::for_route(&cfg.models["lab/work"], Route::Skydive, None, Some(key))?;
            History::new(&session, "lab/work", &client, partition)
        };
        let mut first = history("before", Some([1; 16]))?;
        assert!(
            first
                .validate(&json!({"history":{"id":"unexpected"}}))
                .is_err()
        );
        assert!(first.validate(&json!({"state_revision":1})).is_err());
        first.validate(&json!({"history":{"retention_days":365}}))?;
        assert_eq!(first.session["retention_days"], RETENTION_DAYS);
        first
            .transact(|db| {
                apply(
                    db,
                    json!({"base_revision":0,"update_id":"keep",
            "upsert_tasks":[{"id":4,"state":"queued"}],
            "upsert_items":[{"id":1,"ciphertext":"sealed"}]}),
                    json!({"id":"provider"}),
                )
            })
            .await?;
        drop(first);
        for (key, partition, resume) in [
            ("after", Some([1; 16]), true),
            ("before", Some([2; 16]), false),
            ("before", None, false),
        ] {
            let mut offer = json!({});
            history(key, partition)?.bootstrap(&mut offer).await?;
            assert_eq!(offer["history"]["resume"], resume);
            assert!(!offer.to_string().contains("sealed"));
            assert_eq!(offer["state_snapshot"]["revision"], u64::from(resume));
            assert_eq!(offer["state_snapshot"]["items"], json!([]));
            if resume {
                assert_eq!(offer["state_snapshot"]["next_task_id"], 5);
            }
        }
        Ok(())
    }

    fn empty_archive(session: &Session) -> History {
        History {
            path: session.log_path().with_extension("test.sqlite"),
            lease: session.writer_lease(),
            db: None,
            revision: 0,
            origin: 0,
            paged: None,
            session: Value::Null,
            fragments: Fragments::default(),
            transfers: HashMap::new(),
        }
    }

    #[tokio::test]
    async fn pinned_items_expire_with_their_own_timestamps_and_ties_sort_by_id() -> Result<()> {
        let home = tempfile::tempdir()?;
        let session = Session::open(home.path(), None, false, String::new(), String::new())?;
        let mut history = empty_archive(&session);
        history
            .transact(|db| {
                // Include seconds, milliseconds and equivalent ISO timestamps.
                // The old value of b expires while a newer b is still current.
                let now: i64 = db.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
                let before = now - 2 * 86400;
                let iso: String =
                    db.query_row("SELECT datetime(?1,'unixepoch')", [before], |r| r.get(0))?;
                let records = [
                    json!({"id":3}),
                    json!({"id":"z","created":iso}),
                    json!({"id":"b","created":before*1000}),
                    json!({"id":"a","created":before.to_string()}),
                    json!({"id":"recent","created":now}),
                ];
                apply(
                    db,
                    json!({"base_revision":0,"update_id":"insert","upsert_items":records}),
                    json!({"id":"test"}),
                )?;
                pin(db, 1)?;
                let ids = || -> Result<Vec<Value>> {
                    let items: Vec<Value> = serde_json::from_slice(&page(db, 1, 0, false)?)?;
                    Ok(items.into_iter().map(|item| item["id"].clone()).collect())
                };
                assert_eq!(
                    ids()?,
                    [
                        json!("recent"),
                        json!("a"),
                        json!("b"),
                        json!("z"),
                        json!(3)
                    ]
                );
                apply(
                    db,
                    json!({"base_revision":1,"update_id":"edit",
                    "upsert_items":[{"id":"b","created":now}]}),
                    json!({"id":"test"}),
                )?;
                prune(db, &json!({"retention_days":1}))?;
                assert_eq!(ids()?, [json!("recent"), json!(3)]);
                pin(db, 1)?;
                assert_eq!(ids()?, [json!("b"), json!("recent"), json!(3)]);
                Ok(())
            })
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_batch_rollback_expiry_and_writer_lifetime() -> Result<()> {
        let home = tempfile::tempdir()?;
        let session = Session::open(home.path(), None, false, String::new(), String::new())?;
        let mut history = empty_archive(&session);
        history
            .transact(|db| {
                apply(
                    db,
                    json!({"update_id":"first","base_revision":0,
            "upsert_files":[{"id":"keep"}],"upsert_items":[{"id":1,"expires_at":1600000000},
            {"id":2,"expires_at":"2020-01-02T00:00:00Z"},{"id":3}]}),
                    json!({"id":"test"}),
                )
            })
            .await?;
        for invalid in [
            json!({"update_id":"first","base_revision":0,"delete_file_ids":["keep"]}),
            json!({"update_id":"next","base_revision":1,"delete_file_ids":["keep"],"upsert_items":[{"id":4},{}]}),
            json!({"update_id":"skip","base_revision":5,"delete_file_ids":["keep"]}),
            json!({"update_id":"future","base_revision":1,"upsert_unknown":[]}),
        ] {
            assert!(
                history
                    .transact(move |db| apply(db, invalid, Value::Null))
                    .await
                    .is_err()
            );
        }
        let (snapshot, _) = history.transact(snapshot).await?.unwrap();
        assert_eq!(snapshot["revision"], 1);
        assert_eq!(snapshot["files"], json!([{"id":"keep"}]));
        assert_eq!(snapshot["items"], json!([]));
        let values = history.transact(|db| page(db, 0, 0, false)).await?;
        assert_eq!(serde_json::from_slice::<Value>(&values)?, json!([{"id":3}]));

        history
            .transact(|db| {
                let batch = |n: i64| json!({"update_id":format!("event-{n}"),"base_revision":n});
                for n in 1..=RECENT {
                    apply(db, batch(n), json!({"id":"test"}))?;
                }
                assert_eq!(apply(db, batch(1), Value::Null)?.0, 2);
                let mut conflict = batch(1);
                conflict["delete_file_ids"] = json!(["keep"]);
                assert!(apply(db, conflict, Value::Null).is_err());
                apply(db, batch(RECENT + 1), json!({"id":"test"}))?;
                assert!(apply(db, batch(1), Value::Null).is_err());
                assert_eq!(checkpoint(db)?.unwrap().0, RECENT + 2);
                Ok(())
            })
            .await?;
        drop(session);
        assert!(history.transact(|_| Ok(())).await.is_err());
        Ok(())
    }
}

//! Optional binary data is always the final field of an event. The ordinary
//! Entry is its metadata projection, so a checkpoint, task title or history
//! digest never needs a second copy of the encoded data.
use super::Entry;
use anyhow::{Context, Result, ensure};
use base64::{engine::general_purpose::STANDARD, read::DecoderReader, write::EncoderWriter};
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
};

const FIELD: &str = ",\"base64\":\"";
const END: &[u8] = b"\"}\n";
const BLOCK: usize = 16 << 10;

/// The task lock protects the whole append. Keep the newline last so tail
/// recovery can distinguish an interrupted encode from a committed record.
pub(super) fn write(file: &mut File, entry: &Entry, data: &[u8]) -> Result<u64> {
    let mut prefix = serde_json::to_vec(entry)?;
    debug_assert_eq!(prefix.last(), Some(&b'}'));
    prefix.pop();
    let encoded = base64::encoded_len(data.len(), true).context("payload too large")?;
    let mut output = BufWriter::with_capacity(BLOCK, file);
    output.write_all(&prefix)?;
    output.write_all(FIELD.as_bytes())?;
    {
        let mut encoder = EncoderWriter::new(&mut output, &STANDARD);
        encoder.write_all(data)?;
        encoder.finish()?;
    }
    output.write_all(END)?;
    output.flush()?;
    Ok((prefix.len() + FIELD.len() + encoded + END.len()) as u64)
}

// Journal text and nested receipts can contain arbitrary JSON. Only treat
// the literal delimiter as framing when the preceding object is complete.
// An escaped quote inside a user's text cannot match the delimiter.
fn prefix(line: &mut [u8], from: usize) -> Option<(usize, Entry)> {
    let start = from.saturating_sub(FIELD.len() - 1);
    let at = start
        + line[start..]
            .windows(FIELD.len())
            .rposition(|s| s == FIELD.as_bytes())?;
    line[at] = b'}';
    let parsed = serde_json::from_slice(&line[..=at]);
    line[at] = b',';
    Some((at, parsed.ok()?))
}

pub(super) fn preview(line: &mut [u8]) -> Option<Entry> {
    // A bounded picker read usually ends inside the first large payload.
    // Its title is still completely contained in the preceding metadata.
    serde_json::from_slice(line)
        .ok()
        .or_else(|| prefix(line, 0).map(|(_, entry)| entry))
}

// A long text event may span several blocks before the delimiter. Scan
// each new block once, including any field name split across two reads.
fn read_head(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<Option<(usize, Entry)>> {
    loop {
        let from = line.len();
        let n = reader.take(BLOCK as u64).read_until(b'\n', line)?;
        if let Some(header) = prefix(line, from) {
            return Ok(Some(header));
        }
        if n < BLOCK || line.ends_with(b"\n") {
            return Ok(None);
        }
    }
}

// The projection lets serde skip small payloads directly. Ordinary
// desktop receipts take this path without searching for a delimiter.
pub(super) fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<usize> {
    let len = reader.take(BLOCK as u64).read_until(b'\n', line)?;
    if len < BLOCK || line.ends_with(b"\n") {
        return Ok(len);
    }
    let header = match prefix(line, 0) {
        Some(header) => Some(header),
        None => read_head(reader, line)?,
    };
    finish_line(reader, line, header)
}

/// Read a metadata-only view of one JSONL record into a reusable buffer.
/// The returned byte count includes any omitted payload and identifies the
/// next record on disk. A header and plain text records pass through intact.
pub fn read_metadata(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<usize> {
    line.clear();
    let header = read_head(reader, line)?;
    finish_line(reader, line, header)
}

// Validate JSON string framing without allocating the archived payload
// or decoding its contents. A checksum is verified only on actual use.
fn finish_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    header: Option<(usize, Entry)>,
) -> Result<usize> {
    let mut len = line.len();
    let Some((at, _)) = header else {
        return Ok(len);
    };
    let start = at + FIELD.len();
    // A block can end between the closing quote, brace and newline.
    // Keep that short suffix for the final framing check.
    loop {
        let complete = line.ends_with(b"\n");
        let end = line.len().saturating_sub(END.len()).max(start);
        // Visit every byte of this bounded block. A bitwise reduction lets
        // the compiler check several bytes at once. An early-exit branch
        // per byte otherwise dominates reopening long, compacted journals.
        let valid = line[start..end].iter().fold(true, |valid, b| {
            valid & matches!(b, 0x20..=0x7e) & !matches!(b, b'"' | b'\\')
        });
        ensure!(valid, "invalid inline payload string");
        if complete {
            ensure!(
                line[start..].ends_with(END),
                "invalid inline payload ending"
            );
            line.truncate(at);
            line.extend_from_slice(b"}\n");
            return Ok(len);
        }
        line.copy_within(end.., start);
        line.truncate(start + line.len() - end);
        let n = reader.take(BLOCK as u64).read_until(b'\n', line)?;
        ensure!(n != 0, "incomplete inline payload");
        len += n;
    }
}

/// A read-only handle to one event's encoded bytes. Opening the handle
/// reads just the metadata, leaving allocation and decoding to the consumer.
pub struct Payload {
    reader: BufReader<File>,
}

impl Payload {
    /// Resolve a byte ID in an already verified journal. The payload must
    /// be part of that exact event, alongside its metadata.
    pub fn at(file: File, id: u64) -> Result<(Entry, Self)> {
        let (entry, payload) = Self::record(file, id)?;
        Ok((entry, payload.context("missing inline payload")?))
    }

    /// Plain records end here. A binary record remains positioned at the
    /// first encoded byte until its consumer has checked the metadata.
    pub(super) fn record(mut file: File, id: u64) -> Result<(Entry, Option<Self>)> {
        ensure!(id > 0, "expected a journal event ID");
        file.seek(SeekFrom::Start(id - 1))?;
        let mut reader = BufReader::with_capacity(BLOCK, file);
        let mut preceding = [0];
        reader.read_exact(&mut preceding)?;
        ensure!(preceding[0] == b'\n', "offset is not a journal event ID");
        let mut line = Vec::new();
        let Some((at, entry)) = read_head(&mut reader, &mut line)? else {
            ensure!(line.ends_with(b"\n"), "incomplete session record");
            return Ok((Entry::parse(&line, id)?, None));
        };
        Entry::validate_position(entry.id, id)?;
        reader.seek_relative(-((line.len() - at - FIELD.len()) as i64))?;
        Ok((entry, Some(Self { reader })))
    }

    /// Decode only the declared byte count. Check both the exact decoded
    /// size and the closing delimiter before releasing bytes to the host.
    pub fn decode(mut self, bytes: usize) -> Result<Vec<u8>> {
        let len = base64::encoded_len(bytes, true).context("payload too large")?;
        let mut data = vec![0; bytes];
        let mut input = DecoderReader::new((&mut self.reader).take(len as u64), &STANDARD);
        input.read_exact(&mut data)?;
        ensure!(input.read(&mut [0])? == 0, "payload length changed");
        let mut end = [0; END.len()];
        self.reader.read_exact(&mut end)?;
        ensure!(end == END, "invalid inline payload ending");
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use base64::Engine;
    use serde_json::{Value, json};
    use std::{fs, io::Cursor};

    #[test]
    fn large_payloads_leave_only_metadata_in_the_picker_history_and_text_view() -> Result<()> {
        let store = tempfile::tempdir()?;
        let open = |id| Session::open(store.path(), id, false, String::new(), String::new());
        let mut session = open(None)?;
        let path = session.log_path().to_owned();
        let id = session.id.clone();
        let data = vec![0xfa; 3 * 1024 * 1024 + 2];
        let first = session.next_id();
        let details = json!({"bytes":data.len()});
        session.record_with_payload("user", "Original instruction", details.clone(), &data)?;
        let end = session.next_id();
        assert_eq!(end, fs::metadata(&path)?.len());
        let preview = Session::summary(store.path(), &id)?;
        assert_eq!(
            preview.first_request.as_deref(),
            Some("Original instruction")
        );
        let expected = serde_json::to_string(&session.history)?;
        assert!(expected.len() < 256);
        drop(session);
        let mut restored = open(Some(id.clone()))?;
        assert_eq!(serde_json::to_string(&restored.history)?, expected);
        restored.record_event("compaction", "Saved", json!({"first_kept_id":end}))?;
        restored.record("done", "finish")?;
        drop(restored);
        let resumed = open(Some(id))?;
        assert_eq!(resumed.history.len(), 1);
        assert_eq!(resumed.history[0].text, "finish");
        let mut reader = BufReader::new(File::open(&path)?);
        let mut line = Vec::new();
        assert_eq!(read_metadata(&mut reader, &mut line)? as u64, first);
        assert_eq!(read_metadata(&mut reader, &mut line)? as u64, end - first);
        assert!(line.capacity() <= 4 * BLOCK);
        let view: Value = serde_json::from_slice(&line)?;
        assert!(view.get("base64").is_none());
        assert_eq!(view["details"], details);
        read_metadata(&mut reader, &mut line)?;
        assert_eq!(serde_json::from_slice::<Value>(&line)?["id"], end);
        let (event, body) = Payload::at(File::open(&path)?, first)?;
        assert_eq!(event.id, first);
        assert_eq!(body.decode(data.len())?, data);
        assert!(Payload::at(File::open(&path)?, first + 1).is_err());
        assert!(Payload::at(File::open(&path)?, end).is_err());
        Ok(())
    }

    #[test]
    fn a_torn_payload_preserves_prior_commits_and_the_exact_partial_bytes() -> Result<()> {
        let store = tempfile::tempdir()?;
        let open = |id| Session::open(store.path(), id, false, String::new(), String::new());
        let mut session = open(None)?;
        let path = session.log_path().to_owned();
        let first = session.next_id();
        session.record_with_payload("user", "complete", Value::Null, &[1, 2, 3])?;
        let next = session.next_id();
        let original = fs::read(&path)?;
        session.record_with_payload("user", "incomplete", Value::Null, &vec![7; BLOCK * 4])?;
        let id = session.id.clone();
        drop(session);

        let mut damaged = fs::read(&path)?;
        damaged.truncate(damaged.len() - BLOCK);
        fs::write(&path, &damaged)?;
        let mut resumed = open(Some(id.clone()))?;
        assert_eq!(resumed.history.len(), 2);
        assert_eq!(resumed.history[1].id, next);
        assert_eq!(resumed.history[1].role, "interrupted");
        resumed.record("done", "recovered")?;
        drop(resumed);
        assert!(fs::read(&path)?.starts_with(&original));
        let partial = fs::read_dir(path.parent().unwrap())?
            .flatten()
            .map(|entry| entry.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "partial"))
            .unwrap();
        assert_eq!(fs::read(partial)?, damaged[next as usize..]);
        let (_, body) = Payload::at(File::open(&path)?, first)?;
        assert_eq!(body.decode(3)?, [1, 2, 3]);
        assert_eq!(open(Some(id))?.history[2].text, "recovered");
        Ok(())
    }

    #[test]
    fn payload_delimiters_can_straddle_blocks_without_matching_nested_fields() -> Result<()> {
        let mut entry = Entry {
            id: 1,
            timestamp_ms: 0,
            role: "user".into(),
            text: FIELD.into(),
            details: json!({"a":1, "base64":"nested"}),
        };
        let empty = serde_json::to_vec(&entry)?.len() - 1;
        for boundary in BLOCK - FIELD.len() - 2..=BLOCK + 2 {
            entry.text = format!("{FIELD}{}", "x".repeat(boundary - empty));
            let mut file = tempfile::tempfile()?;
            file.write_all(b"\n")?;
            let size = write(&mut file, &entry, &[1, 2, 3, 4])?;
            let mut buffer = vec![];
            file.seek(SeekFrom::Start(1))?;
            file.read_to_end(&mut buffer)?;
            assert_eq!(buffer.len() as u64, size);
            let raw: Value = serde_json::from_slice(&buffer)?;
            assert_eq!(raw["base64"], STANDARD.encode([1, 2, 3, 4]));
            let mut view = Vec::new();
            assert_eq!(
                read_metadata(&mut Cursor::new(&buffer), &mut view)? as u64,
                size
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&view)?,
                serde_json::to_value(&entry)?
            );
            let (event, payload) = Payload::at(file, 1)?;
            assert_eq!(event.text, entry.text);
            assert_eq!(payload.decode(4)?, [1, 2, 3, 4]);
        }
        Ok(())
    }

    #[test]
    fn payload_endings_are_validated_across_blocks_without_decoding_the_archive() -> Result<()> {
        let head = r#"{"id":1,"timestamp_ms":0,"role":"user","text":"sample","base64":""#;
        for end in BLOCK - 2..=BLOCK + 2 {
            let line = format!("{head}{}\"}}\n", "A".repeat(end - head.len()));
            let mut buf = vec![];
            assert_eq!(read_metadata(&mut line.as_bytes(), &mut buf)?, line.len());
            assert_eq!(
                buf,
                b"{\"id\":1,\"timestamp_ms\":0,\"role\":\"user\",\"text\":\"sample\"}\n"
            );
            for bad in [b'\\', b'"', b'\t', 0xff] {
                let mut broken = line.clone().into_bytes();
                broken[end - 1] = bad;
                assert!(read_metadata(&mut &broken[..], &mut buf).is_err());
            }
            assert!(read_metadata(&mut &line.as_bytes()[..end], &mut buf).is_err());
        }
        Ok(())
    }
}

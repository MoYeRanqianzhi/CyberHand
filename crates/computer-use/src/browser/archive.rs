//! Bounded in-memory ZIP32 artifacts. Output names are generated locally.
//! Input members are data in a map, never paths to extract to disk.
use anyhow::{Context, Result, ensure};
use flate2::{Compression, Crc, write::DeflateEncoder};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

#[derive(Default)]
pub(super) struct Archive {
    bytes: Vec<u8>,
    directory: Vec<u8>,
    count: u16,
}

impl Archive {
    pub fn add(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        ensure!(
            name.len() <= 255
                && name.is_ascii()
                && !name.starts_with('/')
                && !name.contains(['\\', ':'])
                && !name.split('/').any(|s| matches!(s, "" | "." | "..")),
            "invalid archive entry"
        );
        ensure!(
            self.count < u16::MAX && bytes.len() <= 64 << 20,
            "archive limit exceeded"
        );
        let mut crc = Crc::new();
        crc.update(bytes);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes)?;
        let encoded = encoder.finish()?;
        let (method, data) = if encoded.len() < bytes.len() {
            (8u16, encoded.as_slice())
        } else {
            (0u16, bytes)
        };
        ensure!(
            self.bytes.len() + self.directory.len() + data.len() + name.len() * 2 + 128 <= 64 << 20,
            "archive exceeds 64 MiB. Use shorter chunks"
        );

        // These fields are identical in a local file record and the
        // central directory. DOS time is fixed at 1980-01-01 00:00:00.
        let mut fields = Vec::with_capacity(26);
        for v in [20u16, 0, method, 0, 33] {
            fields.extend(v.to_le_bytes());
        }
        for v in [crc.sum(), data.len() as u32, bytes.len() as u32] {
            fields.extend(v.to_le_bytes());
        }
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend([0; 2]);
        self.directory.extend(b"PK\x01\x02\x14\x00");
        self.directory.extend(&fields);
        self.directory.extend([0; 10]);
        self.directory
            .extend((self.bytes.len() as u32).to_le_bytes());
        self.directory.extend(name.as_bytes());
        self.bytes.extend(b"PK\x03\x04");
        self.bytes.extend(fields);
        self.bytes.extend(name.as_bytes());
        self.bytes.extend(data);
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Vec<u8> {
        let start = self.bytes.len() as u32;
        self.bytes.extend(&self.directory);
        self.bytes.extend(b"PK\x05\x06");
        self.bytes.extend([0; 4]);
        self.bytes.extend(self.count.to_le_bytes());
        self.bytes.extend(self.count.to_le_bytes());
        self.bytes
            .extend((self.directory.len() as u32).to_le_bytes());
        self.bytes.extend(start.to_le_bytes());
        self.bytes.extend([0; 2]);
        self.bytes
    }
}

// HAR archives use stored or raw DEFLATE entries. Read the central
// directory first because streaming producers leave sizes and checksums
// in a descriptor after the payload. Reject encrypted, split and ZIP64
// archives and account for decompressed bytes before allocating them.
pub(super) fn members(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    fn field<const N: usize>(input: &[u8], offset: usize) -> Result<[u8; N]> {
        input
            .get(offset..)
            .and_then(|s| s.first_chunk())
            .copied()
            .context("truncated ZIP header")
    }
    fn short(input: &[u8], offset: usize) -> Result<usize> {
        Ok(u16::from_le_bytes(field(input, offset)?) as usize)
    }
    fn long(input: &[u8], offset: usize) -> Result<usize> {
        Ok(u32::from_le_bytes(field(input, offset)?) as usize)
    }
    ensure!(bytes.len() <= 64 << 20, "ZIP exceeds 64 MiB");
    let start = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let end = start
        + bytes[start..]
            .windows(4)
            .rposition(|s| s == b"PK\x05\x06")
            .context("ZIP directory missing")?;
    let tail = &bytes[end..];
    let count = short(tail, 10)?;
    ensure!(
        long(tail, 4)? == 0
            && short(tail, 8)? == count
            && count <= 20001
            && short(tail, 20)? + 22 == tail.len(),
        "invalid ZIP directory"
    );
    let offset = long(tail, 16)?;
    ensure!(
        end.checked_sub(offset) == Some(long(tail, 12)?),
        "invalid ZIP directory offset"
    );
    let payload = &bytes[..offset];
    let mut dir = &bytes[offset..end];
    let mut budget = 64usize << 20;
    // Also bound work on malformed overlapping streams which consume
    // many input blocks without producing much decompressed data.
    let mut compressed_budget = payload.len();
    let mut files = BTreeMap::new();
    for _ in 0..count {
        ensure!(
            dir.starts_with(b"PK\x01\x02") && short(dir, 34)? == 0,
            "invalid ZIP entry"
        );
        let flags = short(dir, 8)?;
        let method = short(dir, 10)?;
        ensure!(
            flags & !0x80e == 0 && matches!(method, 0 | 8),
            "unsupported ZIP encoding"
        );
        let checksum = long(dir, 16)?;
        let compressed = long(dir, 20)?;
        compressed_budget = compressed_budget
            .checked_sub(compressed)
            .context("overlapping ZIP streams")?;
        let size = long(dir, 24)?;
        budget = budget
            .checked_sub(size)
            .context("expanded ZIP exceeds 64 MiB")?;
        let len = short(dir, 28)?;
        ensure!((1..=1024).contains(&len), "invalid ZIP member name length");
        let name = std::str::from_utf8(dir.get(46..46 + len).context("invalid ZIP name")?)?;
        ensure!(
            !name.contains(['\\', ':', '\0'])
                && !name
                    .trim_end_matches('/')
                    .split('/')
                    .any(|s| matches!(s, "" | "." | "..")),
            "invalid ZIP name"
        );
        let header = payload
            .get(long(dir, 42)?..)
            .context("invalid ZIP local offset")?;
        ensure!(
            header.starts_with(b"PK\x03\x04")
                && short(header, 6)? == flags
                && short(header, 8)? == method
                && short(header, 26)? == len
                && header.get(30..30 + len) == Some(name.as_bytes()),
            "inconsistent ZIP headers"
        );
        let at = 30 + len + short(header, 28)?;
        let data = header
            .get(at..)
            .and_then(|s| s.get(..compressed))
            .context("truncated ZIP payload")?;
        let decoded = if method == 0 {
            ensure!(data.len() == size, "invalid ZIP stored length");
            data.to_vec()
        } else {
            let mut decoder = flate2::read::DeflateDecoder::new(data);
            let mut v = Vec::new();
            (&mut decoder).take(size as u64 + 1).read_to_end(&mut v)?;
            ensure!(
                v.len() == size && decoder.total_in() == data.len() as u64,
                "invalid ZIP expanded length"
            );
            v
        };
        let mut crc = Crc::new();
        crc.update(&decoded);
        ensure!(crc.sum() as usize == checksum, "incorrect ZIP checksum");
        ensure!(
            files.insert(name.to_owned(), decoded).is_none(),
            "duplicate ZIP member"
        );
        dir = dir
            .get(46 + len + short(dir, 30)? + short(dir, 32)?..)
            .context("truncated ZIP directory")?;
    }
    ensure!(dir.is_empty(), "unexpected ZIP directory data");
    Ok(files)
}

#[test]
fn members_verify_payload_boundaries_names_and_checksums() {
    let mut archive = Archive::default();
    archive.add("log.har", b"{}").unwrap();
    archive.add("entries/1", &[1; 4096]).unwrap();
    let mut bytes = archive.finish();
    let items = members(&bytes).unwrap();
    assert_eq!(items["log.har"], b"{}");
    assert_eq!(items["entries/1"], [1; 4096]);
    for cut in 0..bytes.len() {
        assert!(members(&bytes[..cut]).is_err());
    }
    bytes[37] ^= 1;
    assert!(members(&bytes).is_err());
    let mut archive = Archive::default();
    archive.add("a", b"1").unwrap();
    archive.add("a", b"2").unwrap();
    assert!(members(&archive.finish()).is_err());
}

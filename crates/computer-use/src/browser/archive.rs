//! ZIP32 output for bounded, in-memory browser artifacts. Paths are
//! generated locally, never derived from URL paths or response headers.
//! No archive reader or extraction permissions are needed to export.
use anyhow::{Result, ensure};
use flate2::{Compression, Crc, write::DeflateEncoder};
use std::io::Write;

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

//! Image data crosses the API as bytes. The desktop service never resolves
//! a file path from a peer. Copies and history snapshots then share one
//! immutable, premultiplied image until the last reference disappears.
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tiny_skia::Pixmap;

/// Maximum combined encoded image bytes in one annotation batch.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_PIXELS: usize = 16_777_216;
pub(super) const RETAINED_PIXELS: usize = MAX_PIXELS * 2;

// Decoding a replacement needs room for both versions until validation
// and presentation succeed. Share that headroom across *all* in-flight
// batches. The committed board remains subject to the lower retained cap.
const DECODE_PIXELS: usize = RETAINED_PIXELS + MAX_PIXELS;

/// A PNG or JPEG. JSON uses a Base64 string without a data URL prefix.
#[derive(Clone, Debug)]
pub struct Picture(Source);

#[derive(Clone, Debug)]
enum Source {
    Bytes(Vec<u8>),
    Decoded(Arc<Bitmap>),
}

#[derive(Debug)]
struct Bitmap {
    pixels: Pixmap,
    reservation: Reservation,
}

// Count retained pixels once, including the undo and safety histories.
// A failed decode or failed batch returns its reservation automatically.
#[derive(Debug)]
struct Reservation(Arc<AtomicUsize>, usize);

impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

impl Reservation {
    fn claim(total: &Arc<AtomicUsize>, w: usize, h: usize) -> Result<Self> {
        let pixels = w.checked_mul(h).context("invalid image dimensions")?;
        ensure!(
            (1..=MAX_PIXELS).contains(&pixels) && w.max(h) <= 32768,
            "image exceeds 16 megapixels or 32768 pixels on one side"
        );
        total
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n + pixels <= DECODE_PIXELS).then_some(n + pixels)
            })
            .map_err(|_| {
                anyhow::anyhow!("annotation decode memory is full. Try fewer or smaller images.")
            })?;
        Ok(Self(total.clone(), pixels))
    }
}

impl Picture {
    /// The encoded size before the board takes ownership. History entries
    /// share decoded pixels and retain no source bytes.
    pub fn encoded_len(&self) -> usize {
        match &self.0 {
            Source::Bytes(b) => b.len(),
            Source::Decoded(_) => 0,
        }
    }

    pub fn new(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            (1..=MAX_BYTES).contains(&bytes.len()),
            "image must contain 1 byte to 8 MiB"
        );
        Ok(Self(Source::Bytes(bytes)))
    }

    /// The caller opens the file with its own path and permission policy.
    pub fn read(reader: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        reader.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        Self::new(bytes)
    }

    pub(crate) fn into_bytes(self) -> Result<Vec<u8>> {
        match self.0 {
            Source::Bytes(bytes) => Ok(bytes),
            Source::Decoded(_) => anyhow::bail!("image already decoded"),
        }
    }

    pub(super) fn pixels(&self) -> &Pixmap {
        match &self.0 {
            Source::Decoded(bitmap) => &bitmap.pixels,
            Source::Bytes(_) => unreachable!("the board decodes images before dispatch"),
        }
    }

    // Most edits need no history walk. The reservation belongs to the
    // whole board, including concurrent decodes and pending commands.
    pub(super) fn under_pressure(&self) -> bool {
        matches!(&self.0, Source::Decoded(bitmap)
            if bitmap.reservation.0.load(Ordering::Relaxed) > RETAINED_PIXELS)
    }

    pub(super) fn decode(&mut self, total: &Arc<AtomicUsize>) -> Result<()> {
        let Source::Bytes(bytes) = &self.0 else {
            return Ok(());
        };
        // Check dimensions before a codec can allocate a full output. The
        // PNG decoder validates the header and CRC itself on actual decode.
        let (reservation, pixels) =
            if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
                let w = u32::from_be_bytes(bytes[16..20].try_into()?) as usize;
                let h = u32::from_be_bytes(bytes[20..24].try_into()?) as usize;
                let reservation = Reservation::claim(total, w, h)?;
                let image = Pixmap::decode_png(bytes).context("invalid PNG")?;
                ensure!(
                    (image.width(), image.height()) == (w as u32, h as u32),
                    "PNG dimensions changed"
                );
                (reservation, image)
            } else {
                ensure!(
                    bytes.starts_with(&[0xff, 0xd8]),
                    "expected PNG or JPEG data"
                );
                let mut decoder = turbojpeg::Decompressor::new()?;
                let header = decoder.read_header(bytes).context("invalid JPEG")?;
                let (width, height) = (header.width, header.height);
                let reservation = Reservation::claim(total, width, height)?;
                let mut pixels =
                    Pixmap::new(width as u32, height as u32).context("invalid JPEG dimensions")?;
                decoder.decompress(
                    bytes,
                    turbojpeg::Image {
                        pixels: pixels.data_mut(),
                        width,
                        height,
                        pitch: width * 4,
                        format: turbojpeg::PixelFormat::RGBA,
                    },
                )?;
                (reservation, pixels)
            };
        self.0 = Source::Decoded(Arc::new(Bitmap {
            pixels,
            reservation,
        }));
        Ok(())
    }
}

impl Serialize for Picture {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Source::Bytes(bytes) = &self.0 else {
            return Err(serde::ser::Error::custom("image already decoded"));
        };
        serializer.serialize_str(&STANDARD.encode(bytes))
    }
}

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > MAX_BYTES.div_ceil(3) * 4 {
            return Err(serde::de::Error::custom("image exceeds 8 MiB"));
        }
        Self::new(STANDARD.decode(encoded).map_err(serde::de::Error::custom)?)
            .map_err(serde::de::Error::custom)
    }
}

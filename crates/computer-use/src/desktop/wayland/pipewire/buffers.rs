//! SPA shared memory. Mapping an fd never creates a Rust reference to
//! bytes concurrently written by another node. The graph transfers buffer
//! ownership via spa_io_buffers and releases it after the copy.
use super::{CURSOR, Fields, Format, Point};
use anyhow::{Context, Result, bail, ensure};
use memmap2::{MmapOptions, MmapRaw};
use std::{
    collections::HashMap,
    os::fd::OwnedFd,
    sync::atomic::{AtomicU32, Ordering},
};

pub(super) type Memory = HashMap<u32, OwnedFd>;

pub(super) struct Area(MmapRaw, u32);
impl Area {
    fn map(memory: &Memory, id: u32, offset: u32, size: u32, write: bool) -> Result<Self> {
        let file = memory.get(&id).context("unknown PipeWire memory")?;
        let stat = rustix::fs::fstat(file)?;
        ensure!(
            size > 0
                && size <= 512 * 1024 * 1024
                && i64::from(offset) + i64::from(size) <= stat.st_size,
            "invalid PipeWire memory extent"
        );
        let mut options = MmapOptions::new();
        options.offset(offset.into()).len(size as usize);
        Ok(Self(
            if write {
                options.map_raw(file)?
            } else {
                options.map_raw_read_only(file)?
            },
            id,
        ))
    }
    pub fn control(
        memory: &Memory,
        fields: &mut Fields<'_>,
        min_size: u32,
    ) -> Result<Option<Self>> {
        let id = fields.int()?;
        let offset = fields.int()?;
        let size = fields.int()?;
        if id == u32::MAX {
            return Ok(None);
        }
        ensure!(
            size >= min_size && offset.is_multiple_of(4),
            "invalid PipeWire control block"
        );
        Ok(Some(Self::map(memory, id, offset, size, true)?))
    }
    pub fn atom(&self, offset: usize) -> &AtomicU32 {
        assert!(offset.is_multiple_of(4) && offset + 4 <= self.0.len());
        // SAFETY: only aligned, writable control words are shared between
        // nodes as atomics. The lifetime is bounded by the mapping itself.
        unsafe { AtomicU32::from_ptr(self.0.as_mut_ptr().add(offset).cast()) }
    }
    fn word(&self, offset: usize) -> u32 {
        assert!(offset + 4 <= self.0.len());
        // SAFETY: the chunk and metadata descriptors were range checked
        // when this buffer was imported. We currently own the buffer.
        unsafe { self.0.as_ptr().add(offset).cast::<u32>().read_unaligned() }
    }
}

// ClientNode v6 activation prefix (pw_node_activation). The status word
// precedes the flags and two triples of status, required, pending. The
// graph driver resets the counts before scheduling the next cycle.
// In the v1 activation layout the version and driver IDs lie just
// before spa_io_position, after the fixed pair of transport segments.
const CLIENT_VERSION: usize = 540;
const SERVER_VERSION: usize = 544;
const ACTIVE_DRIVER: usize = 548;
const INACTIVE: u32 = 4;
const FINISHED: u32 = 3;
const AWAKE: u32 = 2;
const TRIGGERED: u32 = 1;

pub(super) struct Activation {
    pub signal: OwnedFd,
    pub state: Area,
}

impl Activation {
    pub fn attach(&self) -> Result<()> {
        ensure!(
            self.state.atom(SERVER_VERSION).load(Ordering::Acquire) == 1,
            "unsupported PipeWire activation version"
        );
        self.state.atom(CLIENT_VERSION).store(1, Ordering::Release);
        Ok(())
    }

    pub fn set_driver(&self, id: u32) {
        self.state.atom(ACTIVE_DRIVER).store(id, Ordering::Release);
    }

    pub fn memory(&self) -> u32 {
        self.state.1
    }

    pub fn start(&self) {
        let _ = self.state.atom(0).compare_exchange(
            INACTIVE,
            FINISHED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    pub fn wake(&self) -> Result<bool> {
        let mut bytes = [0; 8];
        rustix::io::read(&self.signal, &mut bytes)?;
        Ok(self
            .state
            .atom(0)
            .compare_exchange(TRIGGERED, AWAKE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok())
    }
    pub fn finish(&self) {
        self.state.atom(0).store(FINISHED, Ordering::Release);
    }
    pub fn trigger(&self) -> Result<()> {
        // Only the last dependency wakes the next node. A graph change
        // can deactivate the target before the port is disconnected. A
        // late notification must never wrap an already drained counter.
        let pending = self.state.atom(16);
        if pending.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)) == Ok(1)
            && self
                .state
                .atom(0)
                .compare_exchange(0, TRIGGERED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            rustix::io::write(&self.signal, &1u64.to_ne_bytes())?;
        }
        Ok(())
    }
}

pub(super) struct Buffer {
    metadata: Area,
    cursor: Option<usize>,
    chunk: usize,
    pixels: Option<Area>,
}

impl Buffer {
    pub fn import(memory: &Memory, f: &mut Fields<'_>, cursor_only: bool) -> Result<Self> {
        let id = f.int()?;
        let offset = f.int()?;
        let size = f.int()?;
        let metadata = Area::map(memory, id, offset, size, false)?;
        let mut cursor = None;
        let mut chunk = 0usize;
        let count = f.int()?;
        ensure!(count <= 64, "too many PipeWire metadata entries");
        for _ in 0..count {
            let ty = f.id()?;
            let len = f.int()? as usize;
            if ty == CURSOR && len >= 28 {
                cursor = Some(chunk);
            }
            ensure!(len <= size as usize, "invalid PipeWire metadata length");
            chunk += len.next_multiple_of(8);
            ensure!(chunk + 16 <= metadata.0.len(), "missing PipeWire chunk");
        }
        ensure!(
            chunk + 16 <= metadata.0.len() && f.int()? == 1,
            "expected one packed PipeWire plane"
        );
        let kind = f.id()?;
        let data = f.int()?;
        let flags = f.int()?;
        let map_offset = f.int()?;
        let capacity = f.int()?;
        // The readable flag belongs to the video plane. A pointer
        // observer needs only the separately mapped metadata, even
        // when the producer has not granted access to the pixels.
        let pixels = if cursor_only {
            None
        } else {
            ensure!(flags & 1 != 0, "PipeWire buffer not readable");
            Some(match kind {
                4 => Area::map(memory, data, map_offset, capacity, false)?,
                1 => {
                    ensure!(
                        data.checked_add(capacity).is_some_and(|end| end <= size),
                        "invalid inline PipeWire buffer"
                    );
                    Area::map(
                        memory,
                        id,
                        offset
                            .checked_add(data)
                            .context("invalid PipeWire offset")?,
                        capacity,
                        false,
                    )?
                }
                _ => bail!("unsupported PipeWire memory type {kind}"),
            })
        };
        Ok(Self {
            metadata,
            cursor,
            chunk,
            pixels,
        })
    }

    pub fn position(&self) -> Option<Point> {
        let pos = self.cursor?;
        (self.metadata.word(pos) != 0).then(|| {
            [
                self.metadata.word(pos + 8) as i32,
                self.metadata.word(pos + 12) as i32,
            ]
        })
    }

    pub fn copy(&self, format: Format, output: &mut Vec<u8>) -> Result<bool> {
        let Some(pixels) = &self.pixels else {
            return Ok(false);
        };
        let [width, height] = format.size.map(|v| v as usize);
        let offset = self.metadata.word(self.chunk) as usize;
        let len = self.metadata.word(self.chunk + 4) as usize;
        let stride = self.metadata.word(self.chunk + 8) as usize;
        let flags = self.metadata.word(self.chunk + 12);
        // The compositor can send cursor-only notifications while the
        // desktop is static. Keep the previous image in that case.
        if len == 0 || flags & 1 != 0 {
            return Ok(false);
        }
        let line = width * 4;
        let stride = if stride == 0 { line } else { stride };
        let bytes = stride
            .checked_mul(height - 1)
            .and_then(|n| n.checked_add(line))
            .context("invalid PipeWire stride")?;
        ensure!(
            stride >= line
                && bytes <= len
                && offset
                    .checked_add(bytes)
                    .is_some_and(|end| end <= pixels.0.len()),
            "PipeWire frame exceeds buffer"
        );
        output.resize(line * height, 0);
        // SAFETY: the producer has completed this buffer. Each row lies
        // inside the checked extent, and the destination is a private Vec.
        unsafe {
            let src = pixels.0.as_ptr().add(offset);
            if stride == line {
                std::ptr::copy_nonoverlapping(src, output.as_mut_ptr(), output.len());
            } else {
                for (row, dest) in output.chunks_exact_mut(line).enumerate() {
                    std::ptr::copy_nonoverlapping(src.add(row * stride), dest.as_mut_ptr(), line);
                }
            }
        }
        if format.rgb {
            for pixel in output.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        Ok(true)
    }
}

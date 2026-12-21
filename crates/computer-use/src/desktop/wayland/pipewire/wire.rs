//! The native PipeWire socket carries one SPA struct per message, plus
//! optional protocol extensions. Objects inside a struct are 8-byte aligned.
//! See https://docs.pipewire.org/page_native_protocol.html and spa/pod/pod.h.
use anyhow::{Context, Result, ensure};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, recvmsg};
use std::{
    collections::VecDeque,
    io::{IoSliceMut, Write},
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::net::UnixStream},
    time::Duration,
};

pub(super) const NONE: u32 = 1;
pub(super) const BOOL: u32 = 2;
pub(super) const ID: u32 = 3;
pub(super) const INT: u32 = 4;
const LONG: u32 = 5;
const STRING: u32 = 8;
pub(super) const RECTANGLE: u32 = 10;
const STRUCT: u32 = 14;
pub(super) const OBJECT: u32 = 15;
const FD: u32 = 18;
const CHOICE: u32 = 19;

#[derive(Default)]
pub(super) struct Builder(Vec<u8>);
impl Builder {
    pub fn word(&mut self, value: u32) {
        self.0.extend(value.to_ne_bytes());
    }
    pub fn pod(&mut self, kind: u32, write: impl FnOnce(&mut Self)) {
        let start = self.0.len();
        self.word(0);
        self.word(kind);
        write(self);
        let size = self.0.len() - start - 8;
        self.0[start..start + 4].copy_from_slice(&(size as u32).to_ne_bytes());
        self.0.resize(self.0.len().next_multiple_of(8), 0);
    }
    pub fn structure(&mut self, write: impl FnOnce(&mut Self)) {
        self.pod(STRUCT, write);
    }
    pub fn int(&mut self, value: u32) {
        self.pod(INT, |b| b.word(value));
    }
    pub fn id(&mut self, value: u32) {
        self.pod(ID, |b| b.word(value));
    }
    pub fn long(&mut self, value: u64) {
        self.pod(LONG, |b| b.0.extend(value.to_ne_bytes()));
    }
    pub fn string(&mut self, value: &str) {
        self.pod(STRING, |b| {
            b.0.extend(value.as_bytes());
            b.0.push(0);
        });
    }
    pub fn dict(&mut self, entries: &[(&str, &str)]) {
        self.structure(|b| {
            b.int(entries.len() as u32);
            for &(k, v) in entries {
                b.string(k);
                b.string(v);
            }
        });
    }
    pub fn object(&mut self, ty: u32, id: u32, write: impl FnOnce(&mut Self)) {
        self.pod(OBJECT, |b| {
            b.word(ty);
            b.word(id);
            write(b);
        });
    }
    pub fn property(&mut self, key: u32, write: impl FnOnce(&mut Self)) {
        self.word(key);
        self.word(0);
        write(self);
    }
    pub fn choice(&mut self, kind: u32, ty: u32, values: &[u32]) {
        self.pod(CHOICE, |b| {
            b.word(kind);
            b.word(0);
            b.word(4);
            b.word(ty);
            for &v in values {
                b.word(v);
            }
        });
    }
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend(bytes);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Fields<'a>(pub &'a [u8]);
impl<'a> Fields<'a> {
    pub fn word(&mut self) -> Result<u32> {
        let (bytes, rest) = self.0.split_first_chunk().context("short SPA integer")?;
        self.0 = rest;
        Ok(u32::from_ne_bytes(*bytes))
    }
    pub fn pod(&mut self) -> Result<(u32, Self)> {
        let size = self.word()? as usize;
        let kind = self.word()?;
        let data = self.0.get(..size).context("short SPA value")?;
        self.0 = self
            .0
            .get(size.next_multiple_of(8)..)
            .context("missing SPA padding")?;
        Ok((kind, Self(data)))
    }
    pub fn typed(&mut self, ty: u32) -> Result<Self> {
        let (kind, pod) = self.pod()?;
        ensure!(ty == kind, "expected SPA type {ty}, got {kind}");
        Ok(pod)
    }
    pub fn int(&mut self) -> Result<u32> {
        self.typed(INT)?.word()
    }
    pub fn id(&mut self) -> Result<u32> {
        self.typed(ID)?.word()
    }
    pub fn string(&mut self) -> Result<&'a str> {
        let bytes = self.typed(STRING)?.0;
        Ok(std::ffi::CStr::from_bytes_until_nul(bytes)?.to_str()?)
    }
    pub fn fd(&mut self, fds: &mut [Option<OwnedFd>]) -> Result<Option<OwnedFd>> {
        let id = i64::from_ne_bytes(self.typed(FD)?.0.try_into()?);
        if id == -1 {
            return Ok(None);
        }
        Ok(Some(
            fds.get_mut(usize::try_from(id)?)
                .and_then(Option::take)
                .context("invalid PipeWire descriptor")?,
        ))
    }
    // A fixed format can still contain a Choice with the selected value
    // first. The child header describes one item, not the whole array.
    pub fn value(&mut self) -> Result<(u32, Self)> {
        let (kind, mut body) = self.pod()?;
        if kind != CHOICE {
            return Ok((kind, body));
        }
        body.word()?;
        body.word()?;
        let len = body.word()? as usize;
        let ty = body.word()?;
        Ok((ty, Self(body.0.get(..len).context("short SPA choice")?)))
    }
}

pub(super) struct Message {
    pub id: u32,
    pub opcode: u32,
    payload: Vec<u8>,
    pub fds: Vec<Option<OwnedFd>>,
}
impl Message {
    pub fn parts(&mut self) -> Result<(Fields<'_>, &mut [Option<OwnedFd>])> {
        Ok((Fields(&self.payload).typed(STRUCT)?, &mut self.fds))
    }
}

pub(super) struct Wire {
    pub socket: UnixStream,
    sequence: u32,
    // A stream socket can coalesce SCM_RIGHTS for several consecutive
    // messages. Assign them in order by the header's descriptor count.
    pending: VecDeque<OwnedFd>,
}
impl Wire {
    pub fn new(fd: OwnedFd) -> Result<Self> {
        let socket = UnixStream::from(fd);
        socket.set_nonblocking(false)?;
        let timeout = Some(Duration::from_secs(2));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        Ok(Self {
            socket,
            sequence: 0,
            pending: VecDeque::new(),
        })
    }

    pub fn send(&mut self, id: u32, opcode: u32, write: impl FnOnce(&mut Builder)) -> Result<()> {
        let mut b = Builder::default();
        b.word(id);
        b.word(0);
        b.word(self.sequence);
        b.word(0);
        b.structure(write);
        let len = b.0.len() - 16;
        ensure!(len <= 0xffffff, "PipeWire message too large");
        b.0[4..8].copy_from_slice(&(opcode << 24 | len as u32).to_ne_bytes());
        self.sequence = self.sequence.wrapping_add(1);
        self.socket.write_all(&b.0)?;
        Ok(())
    }

    fn read(&mut self, mut remaining: &mut [u8]) -> Result<()> {
        while !remaining.is_empty() {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(256))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let result = recvmsg(
                &self.socket,
                &mut [IoSliceMut::new(remaining)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC,
            )?;
            ensure!(result.bytes > 0, "PipeWire remote disconnected");
            ensure!(
                !result.flags.contains(ReturnFlags::CTRUNC),
                "truncated PipeWire descriptors"
            );
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = message {
                    self.pending.extend(fds);
                }
            }
            ensure!(self.pending.len() <= 512, "too many PipeWire descriptors");
            remaining = &mut remaining[result.bytes..];
        }
        Ok(())
    }

    pub fn receive(&mut self) -> Result<Message> {
        let mut header = [0; 16];
        self.read(&mut header)?;
        let mut h = Fields(&header);
        let id = h.word()?;
        let code = h.word()?;
        let size = (code & 0xffffff) as usize;
        h.word()?;
        let count = h.word()? as usize;
        ensure!(
            (8..=1024 * 1024).contains(&size),
            "invalid PipeWire control message size"
        );
        let mut payload = vec![0; size];
        self.read(&mut payload)?;
        ensure!(count <= self.pending.len(), "missing PipeWire descriptors");
        Ok(Message {
            id,
            opcode: code >> 24,
            payload,
            fds: self.pending.drain(..count).map(Some).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_fields_and_consecutive_messages() -> Result<()> {
        let (a, b) = UnixStream::pair()?;
        let mut a = Wire::new(a.into())?;
        let mut b = Wire::new(b.into())?;
        for seq in 1..=2 {
            a.send(0, 2, |body| {
                body.string("odd");
                body.choice(3, ID, &[12, 12, 8]);
                body.int(seq);
            })?;
        }
        for seq in 1..=2 {
            let mut msg = b.receive()?;
            assert_eq!((msg.id, msg.opcode), (0, 2));
            let (mut f, fds) = msg.parts()?;
            assert!(fds.is_empty());
            assert_eq!(f.string()?, "odd");
            let (kind, mut first) = f.value()?;
            assert_eq!((kind, first.word()?), (ID, 12));
            assert_eq!(f.int()?, seq);
            assert!(f.0.is_empty());
        }
        Ok(())
    }

    #[test]
    fn invalid_lengths_and_missing_descriptors_fail_before_use() {
        assert!(Fields(&[0; 7]).pod().is_err());
        assert!(Fields(&[0xff; 16]).pod().is_err());
        let mut b = Builder::default();
        b.pod(FD, |b| b.bytes(&1i64.to_ne_bytes()));
        assert!(Fields(&b.0).fd(&mut []).is_err());
        let mut b = Builder::default();
        b.int(3);
        assert!(Fields(&b.0[..12]).int().is_err());
    }
}

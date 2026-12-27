//! Hyper validates the wire protocol, strips framing and lowercases
//! names in HeaderMap. Preserve the original spelling and interleaving
//! separately, without retaining another copy of any header values.
use hyper::HeaderMap;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Incoming {
    line: Vec<u8>,
    names: Vec<String>,
    status: bool,
    informational: bool,
    value: bool,
    done: bool,
    length: usize,
}

impl Incoming {
    pub fn begin(&mut self) {
        // HTTP/1 connections in this pool have one outstanding request
        // at a time. Further writes of the same request body must not
        // clear a fragmented response header.
        if self.done {
            *self = Self::default()
        }
    }

    pub fn observe(&mut self, bytes: &[u8]) -> Option<Vec<String>> {
        if self.done {
            return None;
        }
        for &byte in bytes {
            self.length += 1;
            if self.length > 512 << 10 {
                self.done = true;
                return Some(Vec::new());
            }
            if byte == b'\n' {
                if !self.status {
                    if !self.line.is_empty() {
                        let status = self
                            .line
                            .split(|c| c.is_ascii_whitespace())
                            .find(|s| s.len() == 3 && s.iter().all(u8::is_ascii_digit));
                        self.informational =
                            status.is_some_and(|v| v.starts_with(b"1") && v != b"101");
                        self.status = true;
                    }
                } else if self.line.is_empty() && !self.value {
                    if self.informational {
                        self.status = false;
                        self.names.clear();
                    } else {
                        self.done = true;
                        return Some(std::mem::take(&mut self.names));
                    }
                } else if self.value && !self.informational && !self.line.is_empty() {
                    self.names
                        .push(String::from_utf8_lossy(&self.line).into_owned());
                }
                self.line.clear();
                self.value = false;
            } else if self.status && byte == b':' {
                self.value = true
            } else if !self.value && byte != b'\r' {
                self.line.push(byte)
            }
        }
        None
    }
}

// Only use values accepted by Hyper. If the parser normalized a header
// differently or the observer ran out of space, report the complete
// validated list rather than guessing a name for an unmatched field.
pub(super) fn ordered(fields: &HeaderMap, names: &[String]) -> Vec<(String, String)> {
    let fallback = || {
        fields
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect()
    };
    if names.len() != fields.len() {
        return fallback();
    }
    let mut values = HashMap::with_capacity(fields.keys_len());
    for key in fields.keys() {
        values.insert(key.as_str(), fields.get_all(key).into_iter());
    }
    let mut result = Vec::with_capacity(names.len());
    for name in names {
        let Some(value) = values
            .get_mut(name.to_ascii_lowercase().as_str())
            .and_then(Iterator::next)
        else {
            return fallback();
        };
        result.push((
            name.clone(),
            String::from_utf8_lossy(value.as_bytes()).into_owned(),
        ));
    }
    result
}

// The HTTP library normalizes field names before encoding. Retain only
// the caller's spelling, never a value. A different set of spellings
// selects a different connector so concurrent calls cannot change the
// presentation of a request already on its way to the socket.
pub(in crate::browser) type Spellings = std::collections::BTreeMap<String, String>;

pub(super) struct Outgoing {
    names: std::sync::Arc<Spellings>,
    header: hyper::body::Bytes,
    remaining: usize,
}

impl Outgoing {
    pub fn new(names: std::sync::Arc<Spellings>) -> Self {
        Self {
            names,
            header: Default::default(),
            remaining: 0,
        }
    }

    // The encoder writes the head contiguously. API requests always
    // use a Full body of known length with framing chosen by Hyper.
    // Return at most one section per write, preserving the boundaries
    // across partial writes and retries without scanning payload bytes.
    pub fn bytes<'a>(&'a mut self, input: &'a [u8]) -> std::io::Result<&'a [u8]> {
        if self.names.is_empty() || input.is_empty() {
            return Ok(input);
        }
        if self.header.is_empty() && self.remaining == 0 {
            let invalid = || std::io::Error::other("unexpected HTTP request framing");
            let end = input
                .windows(4)
                .position(|x| x == b"\r\n\r\n")
                .ok_or_else(invalid)?
                + 4;
            let mut head = input[..end].to_vec();
            for line in head.split_mut(|&c| c == b'\n').skip(1) {
                let Some(pos) = line.iter().position(|&c| c == b':') else {
                    continue;
                };
                let (raw, value) = line.split_at_mut(pos);
                let name = std::str::from_utf8(raw).map_err(|_| invalid())?;
                if name == "content-length" {
                    self.remaining = std::str::from_utf8(&value[1..])
                        .map_err(|_| invalid())?
                        .trim()
                        .parse()
                        .map_err(|_| invalid())?;
                } else if name == "transfer-encoding" {
                    return Err(invalid());
                }
                // The map key was validated as the ASCII lowercase
                // form of this exact field. Offsets cannot change.
                if let Some(case) = self.names.get(name) {
                    raw.copy_from_slice(case.as_bytes());
                }
            }
            self.header = head.into();
        }
        if self.header.is_empty() {
            Ok(&input[..input.len().min(self.remaining)])
        } else {
            Ok(&self.header[..input.len().min(self.header.len())])
        }
    }

    pub fn sent(&mut self, amount: usize) {
        if self.names.is_empty() || amount == 0 {
            return;
        }
        if self.header.is_empty() {
            self.remaining -= amount;
        } else {
            let _ = self.header.split_to(amount);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_writes_never_change_bytes_in_the_entity() {
        let data=b"POST / HTTP/1.1\r\ncontent-length: 14\r\nx-key: x-key\r\n\r\n\r\nx-key: abc\r\nGET / HTTP/1.1\r\nx-key: xyz\r\n\r\n";
        let expected=b"POST / HTTP/1.1\r\nContent-Length: 14\r\nX-KEY: x-key\r\n\r\n\r\nx-key: abc\r\nGET / HTTP/1.1\r\nX-KEY: xyz\r\n\r\n";
        for size in 1..=data.len() {
            let mut out = Outgoing::new(
                Spellings::from([
                    ("x-key".into(), "X-KEY".into()),
                    ("content-length".into(), "Content-Length".into()),
                ])
                .into(),
            );
            let mut sent = Vec::new();
            while sent.len() < data.len() {
                let buf = out.bytes(&data[sent.len()..]).unwrap();
                let n = buf.len().min(size);
                sent.extend_from_slice(&buf[..n]);
                out.sent(n)
            }
            assert_eq!(sent, expected);
        }
    }

    #[test]
    fn informational_blocks_fragments_and_pooled_responses() {
        let reply=b"\r\nHTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: a\r\n\r\nHTTP/1.1 202 Later\r\nX-a: b:c\r\nX-B: yes\r\nx-A: c\r\n\r\nFake: no\r\n\r\n";
        for size in 1..=reply.len() {
            let mut state = Incoming::default();
            for _ in 0..2 {
                state.begin();
                let mut fields = HeaderMap::new();
                fields.append("x-a", "b:c".parse().unwrap());
                fields.append("x-a", "c".parse().unwrap());
                fields.append("x-b", "yes".parse().unwrap());
                let names = reply
                    .chunks(size)
                    .filter_map(|part| state.observe(part))
                    .collect::<Vec<_>>();
                assert_eq!(names.len(), 1);
                assert_eq!(
                    ordered(&fields, &names[0]),
                    vec![
                        ("X-a".into(), "b:c".into()),
                        ("X-B".into(), "yes".into()),
                        ("x-A".into(), "c".into())
                    ]
                );
            }
        }
    }
}

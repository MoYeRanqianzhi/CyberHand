//! Keep JSON's string, number and escape rules. Only comments and trailing
//! commas are extensions. Replace them in place to preserve error locations.
use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use std::{collections::HashSet, fs, io::ErrorKind, path::Path};

/// An explicit .jsonc file and its .json spelling must never silently mask
/// one another. In particular, the same cursor policy must apply everywhere.
/// Callers supply a trusted settings basename without an extension and
/// own the schema. An absent settings file yields the type's default.
pub fn read<T: DeserializeOwned + Default>(home: &Path, name: &str) -> Result<T> {
    let json = home.join(format!("{name}.json"));
    let jsonc = home.join(format!("{name}.jsonc"));
    let mut data = match fs::read(&json) {
        Ok(data) => {
            ensure!(
                !jsonc.try_exists()?,
                "choose either {name}.json or {name}.jsonc"
            );
            data
        }
        Err(e) if e.kind() == ErrorKind::NotFound => match fs::read(&jsonc) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(T::default()),
            Err(e) => return Err(e).with_context(|| format!("cannot read {name}.jsonc")),
        },
        Err(e) => return Err(e).with_context(|| format!("cannot read {name}.json")),
    };
    let bytes = if data.starts_with(&[0xef, 0xbb, 0xbf]) {
        &mut data[3..]
    } else {
        &mut data
    };
    clean(bytes).map_err(|err| anyhow::anyhow!("invalid {name} configuration: {err}"))?;
    serde_json::from_slice(bytes).map_err(|err| {
        // Schema errors may contain the literal value that failed validation.
        // Never echo a credential, even when the file has the wrong shape.
        if name == "auth" {
            anyhow::anyhow!(
                "invalid auth configuration at line {}, column {}",
                err.line(),
                err.column()
            )
        } else {
            anyhow::anyhow!("invalid {name} configuration: {err}")
        }
    })
}

/// Replace comments and trailing commas with spaces in UTF-8 JSONC
/// without a BOM. Byte offsets still address the original source, so an
/// editor can update one setting without serializing the whole file.
/// Reject duplicate object keys here, before a map or JSON value can
/// discard one definition and make an ambiguous edit look valid.
/// The result still needs to be parsed and validated as JSON.
pub fn clean(bytes: &mut [u8]) -> Result<()> {
    let mut i = 0;
    let mut previous = None;
    let mut trailing = None;
    let mut objects = Vec::new();
    let mut string_start = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b' ' | b'\n' | b'\r' | b'\t' => {
                i += 1;
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    bytes[i] = b' ';
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                bytes[i..i + 2].fill(b' ');
                i += 2;
                loop {
                    if i + 1 >= bytes.len() {
                        bail!("unterminated block comment")
                    }
                    if bytes[i..i + 2] == *b"*/" {
                        bytes[i..i + 2].fill(b' ');
                        i += 2;
                        break;
                    }
                    if !matches!(bytes[i], b'\r' | b'\n') {
                        bytes[i] = b' ';
                    }
                    i += 1;
                }
                continue;
            }
            b'"' => {
                // Escaped quotes cannot open a comment in a URL or a note.
                string_start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' => objects.push(HashSet::new()),
            b':' if previous == Some(b'"') => {
                // Only a key is followed by a colon. Decode its escapes
                // with the same parser as the schema, without copying
                // string values such as credentials or audio samples.
                // Leave malformed tokens to the normal JSON diagnostic.
                if let Some(keys) = objects.last_mut()
                    && let Ok(key) = serde_json::from_slice::<String>(&bytes[string_start..i])
                    && !keys.insert(key)
                {
                    // Even key names can contain pasted credentials.
                    let prefix = &bytes[..string_start];
                    let line = 1 + prefix.iter().filter(|&&b| b == b'\n').count();
                    let column = 1 + prefix.iter().rev().take_while(|&&b| b != b'\n').count();
                    bail!("duplicate object key at line {line}, column {column}");
                }
            }
            b']' | b'}' => {
                if c == b'}' {
                    objects.pop();
                }
                if let Some(index) = trailing {
                    bytes[index] = b' ';
                }
            }
            _ => {}
        }
        trailing = (c == b',' && !matches!(previous, None | Some(b'[' | b'{' | b','))).then_some(i);
        previous = Some(c);
        i += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_boundaries_and_invalid_arrays() -> Result<()> {
        let mut b = br#"{// header
            "url": "https://a/\"/*keep*/", "items":[1, /* ok */ ],}"#
            .to_vec();
        clean(&mut b)?;
        let value: serde_json::Value = serde_json::from_slice(&b)?;
        assert_eq!(value["url"], "https://a/\"/*keep*/");
        assert_eq!(value["items"], serde_json::json!([1]));
        for invalid in ["[,]", "[1,,]", "[1/* split */2]", "{,}"] {
            let mut bytes = invalid.as_bytes().to_vec();
            clean(&mut bytes)?;
            assert!(serde_json::from_slice::<serde_json::Value>(&bytes).is_err());
        }
        assert!(clean(&mut b"/*/"[..].to_vec()).is_err());
        Ok(())
    }
}

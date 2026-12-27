//! HAR files are untrusted data. The caller owns file access. Embedded
//! archives are self-contained and never fall back to host files.
use super::archive;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

/// Read a plain or ZIP-compressed HTTP archive, converting attachments
/// to inline bytes suitable for the `route-from-har` command. The resolver
/// receives a relative resource name and a byte limit, only for a plain
/// HAR. Authorize the resolved file against the embedding application's
/// policy, or return an error to disable external resources altogether.
pub fn read_har(
    bytes: &[u8],
    mut resource: impl FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<Value> {
    let mut budget = (64usize << 20)
        .checked_sub(bytes.len())
        .context("HAR exceeds 64 MiB")?;
    let zip = bytes
        .starts_with(b"PK\x03\x04")
        .then(|| archive::members(bytes))
        .transpose()?;
    let manifest = if let Some(files) = &zip {
        let mut logs = files.iter().filter(|(name, _)| name.ends_with(".har"));
        let (_, data) = logs.next().context("ZIP contains no .har file")?;
        ensure!(logs.next().is_none(), "ZIP contains multiple HAR files");
        budget = (64 << 20) - data.len();
        data.as_slice()
    } else {
        bytes
    };
    let mut har: Value = serde_json::from_slice(manifest)?;
    // A fallback route can skip a missing entry list. Fail-closed
    // routing validates that list when compiling the rule.
    let Some(entries) = har
        .pointer_mut("/log/entries")
        .and_then(Value::as_array_mut)
    else {
        return Ok(har);
    };
    ensure!(entries.len() <= 10000, "archive has too many entries");
    for entry in entries {
        for path in ["/request/postData", "/response/content"] {
            let Some(obj) = entry.pointer_mut(path).and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(name) = obj.remove("_file").or_else(|| obj.remove("_sha1")) else {
                continue;
            };
            let name = name.as_str().context("expected HAR resource name")?;
            ensure!(
                !obj.contains_key("_sha1") && !obj.contains_key("text"),
                "ambiguous HAR content"
            );
            let data;
            let body = if let Some(files) = &zip {
                files
                    .get(name)
                    .context("HAR resource missing from ZIP")?
                    .as_slice()
            } else {
                // Only read content-addressed attachments. A crafted HAR
                // cannot name an unrelated local file as a response body.
                let name = name.replace('\\', "/");
                ensure!(
                    name.len() <= 1024
                        && !name.contains(['\0', ':'])
                        && !name.split('/').any(|s| matches!(s, "" | "." | "..")),
                    "invalid HAR resource path"
                );
                let file = name.rsplit('/').next().unwrap();
                let (hash, extension) = file
                    .split_once('.')
                    .context("invalid HAR attachment name")?;
                ensure!(
                    hash.len() == 40
                        && hash.bytes().all(|c| c.is_ascii_hexdigit())
                        && !extension.is_empty()
                        && extension.len() <= 32
                        && extension
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "invalid HAR attachment name"
                );
                data = resource(&name, budget)?;
                ensure!(data.len() <= budget, "HAR resources exceed 64 MiB");
                ensure!(
                    hash.eq_ignore_ascii_case(&format!("{:x}", Sha1::digest(&data))),
                    "HAR attachment content does not match its name"
                );
                &data
            };
            // Charge every reference, even if a small archive aliases
            // a single large response from thousands of entries.
            budget = budget
                .checked_sub(body.len())
                .context("HAR resources exceed 64 MiB")?;
            obj.insert("encoding".into(), json!("base64"));
            obj.insert("text".into(), Value::String(STANDARD.encode(body)));
        }
    }
    Ok(har)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn log(name: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"log":{"entries":[{"response":{"content":{"_file":name}}}]}}))
            .unwrap()
    }
    #[test]
    fn zip_never_resolves_a_host_path() {
        let mut zip = archive::Archive::default();
        zip.add("trace.har", &log("item.bin")).unwrap();
        zip.add("item.bin", &[0, 255, 1]).unwrap();
        let value = read_har(&zip.finish(), |_, _| panic!()).unwrap();
        assert_eq!(
            value["log"]["entries"][0]["response"]["content"]["text"],
            "AP8B"
        );
        let mut zip = archive::Archive::default();
        zip.add("trace.har", &log("missing.bin")).unwrap();
        assert!(read_har(&zip.finish(), |_, _| panic!()).is_err());
    }
    #[test]
    fn external_files_must_be_content_addressed() {
        let name = format!("resources/{:x}.txt", Sha1::digest(b"Hello"));
        assert!(read_har(&log(&name), |_, _| Ok(b"Hello".to_vec())).is_ok());
        assert!(read_har(&log(&name), |_, _| Ok(b"Other".to_vec())).is_err());
        for path in [
            "passwords.txt",
            "../secret",
            "C:/key",
            &format!("../{name}"),
            &format!("\\{name}"),
        ] {
            assert!(read_har(&log(path), |_, _| panic!()).is_err());
        }
    }
}

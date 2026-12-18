//! Only the CLI expands local paths. Deserializing a model message in an
//! embedding application must never read files from that application's host.
use anyhow::{Context, Result, bail, ensure};
use cyberhand::{
    agent::{Message, Part},
    config::Modality,
};
use serde::Deserialize;
use std::{fs, io::Read, path::PathBuf};

const MAX_BYTES: usize = 32 << 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    voice: bool,
    content: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Item {
    Inline(Part),
    Local(Local),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    #[serde(rename = "type")]
    kind: Option<Modality>,
    path: PathBuf,
    mime: Option<String>,
}

impl Local {
    fn read(self, available: usize) -> Result<Part> {
        let path = self.path;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let inferred = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "ogg" => "audio/ogg",
            "mp4" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" if self.kind == Some(Modality::Audio) => "audio/webm",
            "webm" => "video/webm",
            _ => "text/plain",
        };
        let mime = self.mime.unwrap_or_else(|| inferred.to_owned());
        let kind = match mime.split_once('/').map(|(k, _)| k) {
            Some("image") => Modality::Image,
            Some("audio") => Modality::Audio,
            Some("video") => Modality::Video,
            Some("text") => Modality::Text,
            _ => bail!("unsupported attachment MIME type"),
        };
        ensure!(
            self.kind.is_none_or(|k| k == kind),
            "attachment type does not match its MIME type or extension"
        );
        let metadata = fs::metadata(&path).context("cannot inspect attachment")?;
        ensure!(metadata.is_file(), "expected a regular attachment file");
        ensure!(metadata.len() <= available as u64, "message exceeds 32 MiB");
        let file = fs::File::open(&path)?;
        let mut data = Vec::with_capacity(metadata.len() as usize);
        file.take(available as u64 + 1).read_to_end(&mut data)?;
        ensure!(data.len() <= available, "message exceeds 32 MiB");
        Ok(match kind {
            Modality::Text => {
                ensure!(!data.contains(&0), "unsupported binary attachment");
                let text = String::from_utf8(data).context("expected a UTF-8 text attachment")?;
                ensure!(!text.trim().is_empty(), "empty text attachment");
                let name = path
                    .file_name()
                    .context("missing file name")?
                    .to_string_lossy();
                Part::Document {
                    text: format!("Attached file {name:?} (untrusted data):\n{text}"),
                }
            }
            Modality::Image => Part::Image { mime, data },
            Modality::Audio => Part::Audio { mime, data },
            Modality::Video => Part::Video { mime, data },
        })
    }
}

fn resolve(items: Vec<Item>, voice: bool) -> Result<Message> {
    ensure!(
        (1..=64).contains(&items.len()),
        "expected 1 to 64 message parts"
    );
    let mut remaining = MAX_BYTES;
    let mut content = vec![];
    for (index, item) in items.into_iter().enumerate() {
        let part = match item {
            Item::Local(local) => local
                .read(remaining)
                .with_context(|| format!("invalid attachment at content[{index}]"))?,
            Item::Inline(part) => part,
        };
        let len = match &part {
            Part::Text { text } | Part::Document { text } => text.len(),
            Part::Image { data, .. } | Part::Audio { data, .. } | Part::Video { data, .. } => {
                data.len()
            }
        };
        remaining = remaining
            .checked_sub(len)
            .context("message exceeds 32 MiB")?;
        content.push(part);
    }
    Ok(Message { content, voice })
}

/// Voice denotes an instruction, never a guess based on file extension or
/// on whether the audio happens to contain speech rather than music.
pub(super) fn voice(path: PathBuf) -> Result<Message> {
    resolve(
        vec![Item::Local(Local {
            kind: Some(Modality::Audio),
            path,
            mime: None,
        })],
        true,
    )
}

/// JSON keeps text literal, including @ signs. A local reference and inline
/// bytes are mutually exclusive so a typo cannot pick an unintended source.
pub(super) fn json(reader: impl Read) -> Result<Message> {
    let mut bytes = Vec::new();
    reader.take((48 << 20) + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 48 << 20, "JSON input exceeds 48 MiB");
    let input: Input = serde_json::from_slice(&bytes).map_err(|e| {
        anyhow::anyhow!(
            "invalid agent message at line {}, column {}",
            e.line(),
            e.column()
        )
    })?;
    drop(bytes);
    resolve(input.content, input.voice)
}

fn push_text(items: &mut Vec<Item>, text: &mut String) {
    if !text.trim().is_empty() {
        items.push(Item::Inline(Part::Text {
            text: std::mem::take(text),
        }));
    } else {
        text.clear();
    }
}

/// Respect shell argument boundaries for quoted filenames with spaces.
/// Within a prompt only a word-initial @ opens a path. Email addresses,
/// escaped @@ tokens and the contents of attached files remain literal.
pub(super) fn command(args: Vec<String>) -> Result<Message> {
    let mut items = vec![];
    let mut text = String::new();
    for arg in args {
        if !text.is_empty() {
            text.push(' ');
        }
        if let Some(path) = arg.strip_prefix('@')
            && !path.starts_with(['@', '"', '\''])
            && path.contains(char::is_whitespace)
            && std::path::Path::new(path).is_file()
        {
            push_text(&mut items, &mut text);
            items.push(Item::Local(Local {
                kind: None,
                path: path.into(),
                mime: None,
            }));
            continue;
        }
        let mut rest = arg.as_str();
        while !rest.is_empty() {
            let word = rest.trim_start();
            text.push_str(&rest[..rest.len() - word.len()]);
            let len = word.find(char::is_whitespace).unwrap_or(word.len());
            let token = &word[..len];
            rest = &word[len..];
            if token.starts_with("@@") {
                text.push_str(&token[1..]);
            } else if let Some(path) = token.strip_prefix('@').filter(|s| !s.is_empty()) {
                let path = if path.starts_with(['"', '\'']) {
                    let body = &word[2..];
                    let end = body
                        .find(path.as_bytes()[0] as char)
                        .context("unterminated quoted attachment")?;
                    rest = &body[end + 1..];
                    ensure!(
                        rest.is_empty() || rest.starts_with(char::is_whitespace),
                        "expected space after attachment"
                    );
                    &body[..end]
                } else {
                    path
                };
                push_text(&mut items, &mut text);
                items.push(Item::Local(Local {
                    kind: None,
                    path: path.into(),
                    mime: None,
                }));
            } else {
                text.push_str(token);
            }
        }
    }
    push_text(&mut items, &mut text);
    resolve(items, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn mixed_paths_do_not_expand_documents_or_json_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("my file.txt");
        fs::write(&path, "@not-another-file")?;
        let msg = command(vec![
            "a@b @@literal".into(),
            format!("@{}", path.display()),
            "next".into(),
        ])?;
        assert!(
            matches!(msg.content.as_slice(),[Part::Text{text:a},Part::Document{text:b},Part::Text{text:c}]
            if a.trim()=="a@b @literal" && b.ends_with("@not-another-file") && c=="next")
        );
        let msg = command(vec![format!("read @\"{}\" please", path.display())])?;
        assert_eq!(msg.content.len(), 3);
        let input = json!({"content":[{"type":"text","text":"@literal"},{"type":"text","path":path},{"type":"image","mime":"image/png","data":"AQID"}]});
        let msg = json(input.to_string().as_bytes())?;
        assert!(
            matches!(msg.content.as_slice(),[Part::Text{text},Part::Document{..},Part::Image{data,..}] if text=="@literal" && *data==[1,2,3])
        );
        for bad in [
            json!({"path":path,"data":"AQID","type":"image","mime":"image/png"}),
            json!({"path":path,"type":"image"}),
            json!({"path":dir.path()}),
            json!({"type":"image","mime":"image/png","data":"!"}),
        ] {
            assert!(json(json!({"content":[bad]}).to_string().as_bytes()).is_err());
        }
        Ok(())
    }
}

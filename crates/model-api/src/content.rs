//! User content is independent of the temporary desktop observation. Validate
//! the entire message before opening a session or starting any model request.
use super::{Api, Model};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::Modality;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

/// Binary parts are bytes for embedders. Only the JSON boundary uses Base64.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Part {
    Text {
        text: String,
    },
    /// The CLI can attach a UTF-8 file. It travels as text, but its body
    /// must not become part of the durable user instruction or a checkpoint.
    #[serde(skip)]
    Document {
        text: String,
    },
    Image {
        mime: String,
        #[serde(deserialize_with = "bytes")]
        data: Vec<u8>,
    },
    Audio {
        mime: String,
        #[serde(deserialize_with = "bytes")]
        data: Vec<u8>,
    },
    Video {
        mime: String,
        #[serde(deserialize_with = "bytes")]
        data: Vec<u8>,
    },
}

fn bytes<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Vec<u8>, D::Error> {
    let data = String::deserialize(de)?;
    STANDARD
        .decode(data)
        .map_err(|_| serde::de::Error::custom("invalid Base64 media"))
}

/// A rejected message identifies the offending part without echoing its
/// contents. The allowed list is the intersection of model and wire support.
#[derive(Debug, Serialize)]
pub struct UnsupportedModality {
    pub model: String,
    pub index: usize,
    pub modality: Modality,
    pub supported: Vec<Modality>,
}

impl std::fmt::Display for UnsupportedModality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "unsupported {:?} input at content[{}] for {}",
            self.modality, self.index, self.model
        )
    }
}
impl std::error::Error for UnsupportedModality {}

impl Part {
    pub fn modality(&self) -> Modality {
        match self {
            Self::Text { .. } | Self::Document { .. } => Modality::Text,
            Self::Image { .. } => Modality::Image,
            Self::Audio { .. } => Modality::Audio,
            Self::Video { .. } => Modality::Video,
        }
    }

    /// An inline format must have a native representation. Never transcribe,
    /// decode frames, or silently send a text-only subset to another endpoint.
    pub fn validate(parts: &[Self], model: &Model) -> Result<()> {
        use Modality::*;
        ensure!(
            (1..=64).contains(&parts.len()),
            "expected 1 to 64 message parts"
        );
        let supported: Vec<_> = model
            .input
            .iter()
            .copied()
            .filter(|m| match m {
                Text | Image => true,
                Audio => model.api != Api::Anthropic,
                Video => model.api == Api::Chat,
            })
            .collect();
        let mut size = 0usize;
        for (index, part) in parts.iter().enumerate() {
            let modality = part.modality();
            if !supported.contains(&modality) {
                return Err(UnsupportedModality {
                    model: format!("{}/{}", model.provider, model.id),
                    index,
                    modality,
                    supported,
                }
                .into());
            }
            let (valid, len) = match part {
                Self::Text { text } | Self::Document { text } => {
                    (!text.trim().is_empty(), text.len())
                }
                Self::Image { mime, data } => (
                    matches!(
                        mime.as_str(),
                        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
                    ),
                    data.len(),
                ),
                Self::Audio { mime, data } => (
                    matches!(mime.as_str(), "audio/wav" | "audio/mpeg" | "audio/mp3")
                        || (model.api == Api::Openai
                            && matches!(mime.as_str(), "audio/ogg" | "audio/webm" | "audio/mp4")),
                    data.len(),
                ),
                Self::Video { mime, data } => (
                    matches!(
                        mime.as_str(),
                        "video/mp4" | "video/webm" | "video/quicktime"
                    ),
                    data.len(),
                ),
            };
            ensure!(
                valid && len > 0,
                "empty or unsupported content format at content[{index}]"
            );
            size = size.saturating_add(len);
            ensure!(size <= 32 << 20, "message exceeds 32 MiB");
        }
        Ok(())
    }

    pub(super) fn wire(&self, api: Api) -> Value {
        match self {
            Self::Text { text } | Self::Document { text } => {
                json!({"type":if api == Api::Openai {"input_text"} else {"text"}, "text":text})
            }
            Self::Image { mime, data } => image(api, mime, data),
            Self::Audio { mime, data } if api == Api::Chat => {
                json!({"type":"input_audio","input_audio":{
                "format":if mime == "audio/wav" {"wav"} else {"mp3"}, "data": STANDARD.encode(data)}})
            }
            Self::Audio { mime, data } => {
                json!({"type":"input_audio","audio_url":url(if mime == "audio/mp3" {"audio/mpeg"} else {mime},data)})
            }
            Self::Video { mime, data } => {
                json!({"type":"video_url","video_url":{"url":url(mime,data)}})
            }
        }
    }
}

fn url(mime: &str, data: &[u8]) -> String {
    let mut url = format!("data:{mime};base64,");
    STANDARD.encode_string(data, &mut url);
    url
}

pub(super) fn image(api: Api, mime: &str, data: &[u8]) -> Value {
    match api {
        Api::Chat => json!({"type":"image_url","image_url":{"url":url(mime,data)}}),
        Api::Openai => json!({"type":"input_image","image_url":url(mime,data)}),
        Api::Anthropic => {
            json!({"type":"image","source":{"type":"base64","media_type":mime,"data":STANDARD.encode(data)}})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Prompt, Tool};
    use cyberhand_config::{Config, Modality::*};
    use std::collections::VecDeque;

    #[test]
    fn verify_modalities_before_encoding_and_omit_media_from_summaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cfg = Config::read(dir.path())?;
        let model = cfg.models.values_mut().next().unwrap();
        let parts = || {
            serde_json::from_value::<Vec<Part>>(json!([
            {"type":"text","text":"Question"},{"type":"image","mime":"image/png","data":"AQID"},
            {"type":"audio","mime":"audio/wav","data":"BAUG"},{"type":"video","mime":"video/mp4","data":"BwgJ"}
        ])).unwrap()
        };
        assert_eq!(
            Part::validate(&parts(), model)
                .unwrap_err()
                .downcast::<UnsupportedModality>()?
                .index,
            2
        );
        model.input = vec![Text, Image, Audio, Video];
        for api in [Api::Openai, Api::Chat, Api::Anthropic] {
            model.api = api;
            let count = match api {
                Api::Anthropic => 2,
                Api::Openai => 3,
                Api::Chat => 4,
            };
            if count < 4 {
                assert_eq!(
                    Part::validate(&parts(), model)
                        .unwrap_err()
                        .downcast::<UnsupportedModality>()?
                        .index,
                    count
                );
            }
            let mut content = parts();
            content.truncate(count);
            let client = Client::for_agent(model, None, None, content, true)?;
            let tools = [Tool {
                name: "handoff".into(),
                description: "Finish".into(),
                parameters: json!({"type":"object"}),
            }];
            let mut p = Prompt {
                instructions: "System",
                user: "Current input",
                exchanges: &VecDeque::new(),
                observation: None,
                tools: &tools,
            };
            let body = client.payload(&p, None)?;
            let values = match api {
                Api::Openai => &body["input"][1],
                Api::Chat => &body["messages"][2],
                Api::Anthropic => &body["messages"][1],
            };
            let content = &values["content"];
            assert_eq!(content.as_array().unwrap().len(), count);
            assert_eq!(content[0]["text"], "Question");
            assert!(content[1].to_string().contains("AQID"));
            match api {
                Api::Openai => assert_eq!(content[2]["audio_url"], "data:audio/wav;base64,BAUG"),
                Api::Chat => {
                    assert_eq!(content[2]["input_audio"]["data"], "BAUG");
                    assert_eq!(content[3]["video_url"]["url"], "data:video/mp4;base64,BwgJ");
                }
                Api::Anthropic => assert_eq!(content[1]["source"]["media_type"], "image/png"),
            }
            assert!(body.to_string().contains("web_search"));
            p.tools = &[];
            let plain = client.payload(&p, None)?.to_string();
            assert!(!plain.contains("AQID") && !plain.contains("web_search"));
        }
        Ok(())
    }
}

//! User content is independent of the temporary desktop observation. Validate
//! the entire message before opening a session or starting any model request.
use super::{Api, Model};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_config::Modality;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::path::Path;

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
    /// Only a recording host can supply a live take. JSON attachments and
    /// tool reads cannot turn a file into an authorized microphone stream.
    #[serde(skip)]
    Microphone(super::Microphone),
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
    /// File attachments and tool reads use the same native formats. A WebM
    /// container defaults to video unless explicitly identified as audio.
    pub fn file_mime(path: &Path, kind: Option<Modality>) -> &'static str {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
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
            "webm" if kind == Some(Modality::Audio) => "audio/webm",
            "webm" => "video/webm",
            _ => "text/plain",
        }
    }

    /// Use the same preflight estimate for pinned attachments and temporary
    /// tool observations. Actual media tokenization depends on the provider.
    pub fn estimated_tokens(&self) -> u64 {
        match self {
            Self::Text { text } | Self::Document { text } => (text.len() as u64).div_ceil(4),
            Self::Image { .. } => 1200,
            Self::Audio { .. } | Self::Microphone(_) | Self::Video { .. } => {
                (self.byte_len() as u64).div_ceil(512).max(1200)
            }
        }
    }

    /// Charge the canonical WAV once, regardless of how much PCM has
    /// already reached the uncommitted remote buffer.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Text { text } | Self::Document { text } => text.len(),
            Self::Image { data, .. } | Self::Audio { data, .. } | Self::Video { data, .. } => {
                data.len()
            }
            Self::Microphone(take) => take.wav().len(),
        }
    }

    pub fn modality(&self) -> Modality {
        match self {
            Self::Text { .. } | Self::Document { .. } => Modality::Text,
            Self::Image { .. } => Modality::Image,
            Self::Audio { .. } => Modality::Audio,
            Self::Microphone(_) => Modality::LiveAudio,
            Self::Video { .. } => Modality::Video,
        }
    }

    /// Only message parts can be attached or replayed from history. Live
    /// streams have their own lifetimes and never authorize a file upload.
    pub fn supported_input(model: &Model) -> Vec<Modality> {
        model
            .input
            .iter()
            .copied()
            .filter(|m| {
                !matches!(m, Modality::LiveVideo | Modality::LiveAudio) && model.supports_input(*m)
            })
            .collect()
    }

    /// Check the declared modality and its wire format before allocating a
    /// file buffer. The same rules apply to a caller's in-memory attachment.
    pub fn check_input(model: &Model, index: usize, kind: Modality, mime: &str) -> Result<()> {
        let supported = Self::supported_input(model);
        if !supported.contains(&kind) {
            return Err(UnsupportedModality {
                model: format!("{}/{}", model.provider, model.id),
                index,
                modality: kind,
                supported,
            }
            .into());
        }
        let realtime = model.api == cyberhand_config::Api::Language(Api::QwenRealtime);
        let valid = match kind {
            Modality::Text => true,
            Modality::Image if realtime => matches!(mime, "image/jpeg" | "image/png"),
            Modality::Audio if realtime => mime == "audio/wav",
            Modality::Image => matches!(
                mime,
                "image/jpeg" | "image/png" | "image/webp" | "image/gif"
            ),
            Modality::Audio => {
                matches!(mime, "audio/wav" | "audio/mpeg" | "audio/mp3")
                    || (model.language_api()? == Api::OpenaiResponses
                        && matches!(mime, "audio/ogg" | "audio/webm" | "audio/mp4"))
            }
            Modality::Video => matches!(mime, "video/mp4" | "video/webm" | "video/quicktime"),
            Modality::LiveVideo | Modality::LiveAudio => unreachable!(),
        };
        ensure!(valid, "unsupported content format at content[{index}]");
        Ok(())
    }

    /// An inline format must have a native representation. Never transcribe,
    /// decode frames, or silently send a text-only subset to another endpoint.
    pub fn validate(parts: &[Self], model: &Model) -> Result<()> {
        ensure!(
            (1..=64).contains(&parts.len()),
            "expected 1 to 64 message parts"
        );
        let mut size = 0usize;
        for (index, part) in parts.iter().enumerate() {
            let len = part.byte_len();
            let mime = match part {
                Self::Text { text } | Self::Document { text } => {
                    ensure!(!text.trim().is_empty(), "empty text at content[{index}]");
                    "text/plain"
                }
                Self::Image { mime, .. } | Self::Audio { mime, .. } | Self::Video { mime, .. } => {
                    mime.as_str()
                }
                Self::Microphone(_) => "audio/wav",
            };
            if let Self::Microphone(take) = part {
                ensure!(
                    index == 0 && model.supports_input(Modality::LiveAudio),
                    "microphone requires live_audio input"
                );
                take.validate(model)?;
            } else {
                Self::check_input(model, index, part.modality(), mime)?;
            }
            if model.api == cyberhand_config::Api::Language(Api::QwenRealtime) {
                match part {
                    Self::Audio { data, .. } => {
                        super::speech::recording(data, 600)?;
                    }
                    Self::Image { .. } => ensure!(
                        len <= super::REALTIME_FRAME_BYTES,
                        "realtime image must be at most 180 KiB"
                    ),
                    _ => {}
                }
            }
            ensure!(len > 0, "empty content at content[{index}]");
            size = size.saturating_add(len);
            ensure!(size <= 32 << 20, "message exceeds 32 MiB");
        }
        Ok(())
    }

    pub(super) fn wire(&self, api: Api) -> Value {
        match self {
            Self::Text { text } | Self::Document { text } => {
                json!({"type":if api == Api::OpenaiResponses {"input_text"} else {"text"}, "text":text})
            }
            Self::Image { mime, data } => image(api, mime, data),
            Self::Audio { mime, data } => audio(api, mime, data),
            Self::Microphone(_) => unreachable!("only Realtime accepts microphone input"),
            Self::Video { mime, data } => {
                json!({"type":"video_url","video_url":{"url":url(mime,data)}})
            }
        }
    }
}

/// Native messages and dictation use the same input schema. Borrow the
/// recording so a long take need not be copied to build a Part.
pub(super) fn audio(api: Api, mime: &str, data: &[u8]) -> Value {
    if api == Api::OpenaiCompletions {
        json!({"type":"input_audio","input_audio":{
            "format":if mime == "audio/wav" {"wav"} else {"mp3"}, "data": STANDARD.encode(data)}})
    } else {
        json!({"type":"input_audio","audio_url":url(if mime == "audio/mp3" {"audio/mpeg"} else {mime},data)})
    }
}

fn url(mime: &str, data: &[u8]) -> String {
    let mut url = format!("data:{mime};base64,");
    STANDARD.encode_string(data, &mut url);
    url
}

pub(super) fn image(api: Api, mime: &str, data: &[u8]) -> Value {
    match api {
        Api::QwenRealtime => unreachable!("Realtime uses the image buffer"),
        Api::OpenaiCompletions => json!({"type":"image_url","image_url":{"url":url(mime,data)}}),
        Api::OpenaiResponses => json!({"type":"input_image","image_url":url(mime,data)}),
        Api::AnthropicMessages => {
            json!({"type":"image","source":{"type":"base64","media_type":mime,"data":STANDARD.encode(data)}})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, Prompt, Tool};
    use cyberhand_config::Modality::*;
    use std::collections::VecDeque;

    #[test]
    fn native_chat_search_follows_the_configured_endpoint() -> Result<()> {
        let mut model: Model = serde_json::from_value(json!({
            "id":"deepseek-v4.1-flash", "type":"chat","tools":true,
            "base_url":"https://api.deepseek.com/v1", "input":["text"], "output":["text"]
        }))?;
        let tools = [Tool {
            name: "handoff".into(),
            description: "Finish".into(),
            parameters: json!({"type":"object"}),
        }];
        let mut prompt = Prompt {
            instructions: "System",
            user: "Question",
            history: &[],
            exchanges: &VecDeque::new(),
            observation: None,
            tools: &tools,
        };
        let question = || {
            vec![Part::Text {
                text: "Question".into(),
            }]
        };
        let direct = Client::for_agent(&model, None, None, question(), true)?;
        let body = direct.payload(&prompt, None)?;
        assert_eq!(body["tools"][1], json!({"type":"deepseek_web_search"}));
        assert!(body.get("web_search_options").is_none());
        model.base_url = "https://api.deepseek.com.example.org/v1".into();
        let gateway = Client::for_agent(&model, None, None, question(), true)?;
        let body = gateway.payload(&prompt, None)?;
        assert!(body["web_search_options"].is_object());
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
        prompt.tools = &[];
        assert!(direct.payload(&prompt, None)?.get("tools").is_none());
        Ok(())
    }

    #[test]
    fn verify_modalities_before_encoding_and_omit_media_from_summaries() -> Result<()> {
        // Start with a known vision profile, independent of catalog ordering.
        let model = &mut serde_json::from_value::<Model>(json!({
            "id":"vision", "type":"chat", "tools":true, "base_url":"https://example.test/v1",
            "input":["text","image"], "output":["text"]
        }))?;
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
        model.output = vec![Text, Audio];
        for api in [
            Api::OpenaiResponses,
            Api::OpenaiCompletions,
            Api::AnthropicMessages,
        ] {
            model.api = cyberhand_config::Api::Language(api);
            let count = match api {
                Api::QwenRealtime => unreachable!(),
                Api::AnthropicMessages => 2,
                Api::OpenaiResponses => 3,
                Api::OpenaiCompletions => 4,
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
                history: &[],
                exchanges: &VecDeque::new(),
                observation: None,
                tools: &tools,
            };
            let body = client.payload(&p, None)?;
            // Allowing audio as an output never authorizes automatically
            // speaking tool calls, reasoning, or summaries.
            assert!(body.get("audio").is_none());
            if api == Api::OpenaiCompletions {
                assert_eq!(body["modalities"], json!(["text"]));
            } else {
                assert!(body.get("modalities").is_none());
            }
            let values = match api {
                Api::QwenRealtime => unreachable!(),
                Api::OpenaiResponses => &body["input"][1],
                Api::OpenaiCompletions => &body["messages"][2],
                Api::AnthropicMessages => &body["messages"][1],
            };
            let content = &values["content"];
            assert_eq!(content.as_array().unwrap().len(), count);
            assert_eq!(content[0]["text"], "Question");
            assert!(content[1].to_string().contains("AQID"));
            match api {
                Api::QwenRealtime => unreachable!(),
                Api::OpenaiResponses => {
                    assert_eq!(content[2]["audio_url"], "data:audio/wav;base64,BAUG")
                }
                Api::OpenaiCompletions => {
                    assert_eq!(content[2]["input_audio"]["data"], "BAUG");
                    assert_eq!(content[3]["video_url"]["url"], "data:video/mp4;base64,BwgJ");
                }
                Api::AnthropicMessages => {
                    assert_eq!(content[1]["source"]["media_type"], "image/png")
                }
            }
            assert!(body.to_string().contains("web_search"));
            p.tools = &[];
            let plain = client.payload(&p, None)?.to_string();
            assert!(!plain.contains("AQID") && !plain.contains("web_search"));
        }
        Ok(())
    }
}

//! DeepSeek's tools endpoint selects a voice without a model parameter.
//! Its default is a WAV container, so request headerless PCM explicitly.
use super::Adapter;
use serde_json::json;

pub(super) const ADAPTER: Adapter = Adapter {
    path: "tools/tts",
    voices: &["stella", "tide"],
    content_types: &["audio/pcm"],
    body: |_, voice, text| json!({"text": text, "voice_id": voice, "format": "pcm"}),
};

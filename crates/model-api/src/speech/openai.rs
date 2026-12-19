//! OpenAI-compatible speech servers select the model and voice separately.
//! Some deployments label raw PCM as a generic binary stream.
use super::Adapter;
use serde_json::json;

pub(super) const ADAPTER: Adapter = Adapter {
    path: "audio/speech",
    voices: &[],
    content_types: &["audio/pcm", "application/octet-stream"],
    body: |model, voice, text| {
        json!({
            "model": model.id, "voice": voice, "input": text, "response_format": "pcm",
        })
    },
};

//! DeepSeek's tools endpoint selects a voice without a model parameter.
//! Its default is a WAV container, so request headerless PCM explicitly.
use super::{Auth, Synthesis, Target, Transcriber, recognition::Input};
use anyhow::Result;
use cyberhand_config::Model;
use serde_json::json;

/// This protocol takes a single WAV without a model field. At 16 kHz
/// mono the two-minute limit is tighter than the file size limit.
pub(super) fn recognition(model: &Model) -> Result<Transcriber> {
    let target = Target::new(&model.base_url, "tools/asr", Auth::Bearer)?;
    Ok(Transcriber::with(target, Input::Multipart(vec![]), 120))
}

pub(super) fn synthesis(model: &Model, voice: &str, text: &str) -> Result<Synthesis> {
    let target = Target::new(&model.base_url, "tools/tts", Auth::Bearer)?;
    let body = json!({"text":text,"voice_id":voice,"format":"pcm"});
    Ok(Synthesis {
        target,
        body,
        output: super::Output::Binary,
    })
}

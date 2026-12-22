//! OpenAI-compatible speech servers select the model and voice separately.
//! Some deployments label raw PCM as a generic binary stream.
use super::{Auth, Synthesis, Target, Transcriber, recognition::Input};
use anyhow::Result;
use cyberhand_config::Model;
use serde_json::json;

pub(super) fn recognition(model: &Model) -> Result<Transcriber> {
    let target = Target::new(&model.base_url, "audio/transcriptions", Auth::Bearer)?;
    Ok(Transcriber::with(
        target,
        Input::Multipart(vec![("model", model.id.clone())]),
        600,
    ))
}

pub(super) fn synthesis(model: &Model, voice: &str, text: &str) -> Result<Synthesis> {
    let target = Target::new(&model.base_url, "audio/speech", Auth::Bearer)?;
    let body = json!({"model":model.id, "voice":voice, "input":text, "response_format":"pcm"});
    Ok(Synthesis {
        target,
        body,
        output: super::Output::Binary,
    })
}

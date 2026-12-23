//! DeepSeek's tools endpoint selects a voice without a model parameter.
//! Its default is a WAV container, so request headerless PCM explicitly.
use super::{Auth, Synthesis, Target, Transcriber, recognition::Input};
use crate::{DeepSeekTool, destination};
use anyhow::Result;
use cyberhand_config::Model;
use serde_json::json;

// Validate the configured origin before selecting its tools directory. The
// local flag still controls proxy use and the requirement for a credential.
fn target(model: &Model, tool: DeepSeekTool) -> Result<Target> {
    let (mut url, local) = destination(&model.base_url, None, false)?;
    tool.set_path(&mut url);
    Ok(Target {
        url,
        local,
        auth: Auth::Bearer,
    })
}

/// This protocol takes a single WAV without a model field. At 16 kHz
/// mono the two-minute limit is tighter than the file size limit.
pub(super) fn recognition(model: &Model) -> Result<Transcriber> {
    let target = target(model, DeepSeekTool::Asr)?;
    Ok(Transcriber::with(target, Input::Multipart(vec![]), 120))
}

pub(super) fn synthesis(model: &Model, voice: &str, text: &str) -> Result<Synthesis> {
    let target = target(model, DeepSeekTool::Tts)?;
    let body = json!({"text":text,"voice_id":voice,"format":"pcm"});
    Ok(Synthesis {
        target,
        body,
        output: super::Output::Binary,
    })
}

//! Speech endpoints using a dedicated key header and model_id.
use super::{Auth, Synthesis, Target, Transcriber, recognition::Input};
use anyhow::{Result, ensure};
use cyberhand_config::Model;
use serde_json::json;

pub(super) fn recognition(model: &Model) -> Result<Transcriber> {
    let target = Target::new(&model.base_url, "v1/speech-to-text", Auth::XiApiKey)?;
    // Word timestamps are unnecessary in an editor and can dwarf the
    // transcript on a long recording. Keep the response text-only.
    let fields = vec![
        ("model_id", model.id.clone()),
        ("timestamps_granularity", "none".into()),
    ];
    Ok(Transcriber::with(target, Input::Multipart(fields), 600))
}

/// The voice ID is one path segment. Reject routing characters before
/// interpolation, even if a server would normalize or decode them again.
pub(super) fn synthesis(model: &Model, voice: &str, text: &str) -> Result<Synthesis> {
    ensure!(
        voice
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
        "expected a speech voice ID"
    );
    let mut target = Target::new(
        &model.base_url,
        &format!("v1/text-to-speech/{voice}/stream"),
        Auth::XiApiKey,
    )?;
    target
        .url
        .query_pairs_mut()
        .append_pair("output_format", "pcm_24000");
    let body = json!({"model_id":model.id, "text":text});
    Ok(Synthesis {
        target,
        body,
        output: super::Output::Binary,
    })
}

//! Speech endpoints using a dedicated key header and model_id.
use super::{Auth, Target, Transcriber, recognition::Input};
use anyhow::Result;
use cyberhand_config::Model;

pub(super) fn recognition(model: &Model) -> Result<Transcriber> {
    let target = Target::new(&model.base_url, "speech-to-text", Auth::XiApiKey)?;
    // Word timestamps are unnecessary in an editor and can dwarf the
    // transcript on a long recording. Keep the response text-only.
    let fields = vec![
        ("model_id", model.id.clone()),
        ("timestamps_granularity", "none".into()),
    ];
    Ok(Transcriber::with(target, Input::Multipart(fields), 600))
}

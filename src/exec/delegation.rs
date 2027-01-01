//! Shared contract for computer_exec in the agent and standalone scripts.
//! Hosts own pointer lifetimes and scheduling. Neither may silently pick a
//! different model, effort, speed or observation policy on behalf of a script.
use super::Request;
use crate::config::{Config, Input};
use anyhow::{Result, ensure};
use cyberhand_computer_use::Options;
use serde::Deserialize;
use std::path::Path;

/// The two inputs use different wire routes. A text-only worker can
/// operate a control tree, and a live-only worker may have no HTTP
/// endpoint. Expose each working mode without probing the credential store.
pub(crate) fn inputs(config: &Config) -> Vec<Input> {
    let Ok((model, effort)) = config.select(None, None) else {
        return Vec::new();
    };
    [Input::Accessibility, Input::Coordinate]
        .into_iter()
        .filter(|&input| {
            let vision = (input == Input::Coordinate).then_some(config.exec.vision);
            model
                .route(input, vision)
                .and_then(|route| {
                    cyberhand_model_api::Client::validate_route(model, route, effort)?;
                    cyberhand_model_api::Client::validate_speed(
                        model,
                        route,
                        config.exec.speed.as_deref(),
                    )
                })
                .is_ok()
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delegate {
    pub task: String,
    pub pointer_id: Option<String>,
    pub cursor_name: Option<String>,
    pub cursor_summary: Option<String>,
    #[serde(default)]
    pub background: bool,
    input: Option<Input>,
    display: Option<String>,
    app: Option<String>,
    window_id: Option<String>,
}

impl Delegate {
    /// A window selector implies control-tree access. Do not drop the
    /// selector or fall back to moving the physical pointer when that
    /// route is unavailable.
    pub fn options(&self, modes: &[Input]) -> Result<Options> {
        ensure!(!self.task.trim().is_empty(), "task cannot be empty");
        let input = self.input.unwrap_or(
            if self.app.is_some() || self.window_id.is_some() || !modes.contains(&Input::Coordinate)
            {
                Input::Accessibility
            } else {
                Input::Coordinate
            },
        );
        ensure!(
            modes.contains(&input),
            "The execution model does not support this input. Check the computer_exec input choices or use computer_use. No actions ran."
        );
        let options = Options {
            input,
            display: self.display.clone(),
            app: self.app.clone(),
            window_id: self.window_id.clone(),
            ..Default::default()
        };
        crate::direct::validate_target(&options)?;
        Ok(options)
    }
}

impl<'a> Request<'a> {
    /// Resolve credentials only once a caller has actually asked to delegate.
    /// Accessibility never inherits the coordinate capture preference.
    pub(crate) fn delegated(
        config: &Config,
        input: Input,
        home: &Path,
        task: &'a str,
    ) -> Result<Self> {
        let (model, effort) = config.select(None, None)?;
        let vision = (input == Input::Coordinate).then_some(config.exec.vision);
        Self::new(model, input, vision, effort, home, task)?
            .with_speed(config.exec.speed.as_deref())
    }
}

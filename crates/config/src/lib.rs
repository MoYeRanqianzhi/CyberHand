//! Read user-owned settings independently of desktop backends and network
//! clients. Listing a model never resolves its credentials or contacts it.
pub mod desktop;
mod jsonc;
mod models;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
pub use desktop::{Cursor, DesktopSettings, Detail, Input, Stop, home};
pub use jsonc::{clean as strip_jsonc, read as read_jsonc};
pub use models::{Api, AsrApi, Cost, LanguageApi, Modality, Model, TtsApi};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
};

/// An explicit request to turn reasoning off. Keep this ID in settings and
/// session records so it survives default resolution. Only the API adapter
/// translates it into the deployment's wire format.
pub const EFFORT_NONE: &str = "none";

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Vision {
    #[default]
    Continuous,
    Single,
    OnDemand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Skydive,
    LiveJpeg,
    Jpeg,
    Single,
    OnDemand,
    Accessibility,
}

impl Route {
    pub fn name(self) -> &'static str {
        match self {
            Self::Skydive => "skydive",
            Self::Jpeg | Self::LiveJpeg => "jpeg",
            Self::Single => "single",
            Self::OnDemand => "on-demand",
            Self::Accessibility => "accessibility",
        }
    }
}

#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Exec {
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub vision: Vision,
}

/// An explicit key source is required even for a compatible mirror. A custom
/// destination never inherits a model's bearer token or provider credentials.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub base_url: String,
    pub api_key_env: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub command: String,
    pub description: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Scope of the built-in file tools. Processes launched by shell or MCP
/// have their own operating-system permissions regardless of this setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileAccess {
    #[default]
    Full,
    Workspace,
}

/// Configuration parsing never searches PATH or starts a process. A custom
/// interpreter is a path, never a command line containing extra arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum ShellProgram {
    #[default]
    Auto,
    GitBash,
    Pwsh,
    PowerShell,
    Cmd,
    Bash,
    Sh,
    Path(PathBuf),
}

impl TryFrom<String> for ShellProgram {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Ok(match value.as_str() {
            "auto" => Self::Auto,
            "git-bash" => Self::GitBash,
            "pwsh" => Self::Pwsh,
            "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            "bash" => Self::Bash,
            "sh" => Self::Sh,
            path if Path::new(path).is_absolute() && !path.contains(['\0', '\r', '\n']) => {
                Self::Path(value.into())
            }
            _ => {
                return Err(
                    "agent.shell_program must be auto, git-bash, pwsh, powershell, cmd, bash, sh or an absolute executable path",
                );
            }
        })
    }
}

/// No implicit choice of main model. In particular, a desktop-only profile
/// need not have permission to receive the main conversation.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub model: String,
    pub effort: Option<String>,
    pub speed: Option<String>,
    /// Encourage parallel work in the main agent. This affects its
    /// instructions only, never model selection, cost settings or limits.
    pub ultrahand: bool,
    /// Preference for the lead agent. Availability is always checked
    /// against the selected deployment, even after a model switch.
    pub persistent: bool,
    pub shell: bool,
    pub shell_program: ShellProgram,
    pub file_access: FileAccess,
    /// One limit for all live descendants of a request. Zero disables
    /// delegation without affecting shell or desktop background jobs.
    pub max_subagents: usize,
    pub search: Option<Service>,
    pub fetch: Option<Service>,
    pub mcp: BTreeMap<String, McpServer>,
    /// Explicit directories only. Keep the implicit directory separate so
    /// opting out never removes a path the user chose to list here.
    pub skills: Vec<PathBuf>,
    /// Skip discovery under the active CyberHand home's skills directory.
    /// Harness tool guides are embedded and independent of this setting.
    pub disable_default_skills_dir: bool,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            model: String::new(),
            effort: None,
            speed: None,
            ultrahand: false,
            persistent: false,
            shell: true,
            shell_program: ShellProgram::Auto,
            file_access: FileAccess::Full,
            max_subagents: 4,
            search: None,
            fetch: None,
            mcp: BTreeMap::new(),
            skills: Vec::new(),
            disable_default_skills_dir: false,
        }
    }
}

// A model can explain what is happening while it waits between gestures.
// Direct control intentionally keeps Cursor::default(). Checking the final
// Detail value here would silently promote an explicit "name" to "summary".
struct ModelCursor(Cursor);

impl Default for ModelCursor {
    fn default() -> Self {
        Self(Cursor {
            detail: Detail::Summary,
            ..Cursor::default()
        })
    }
}

impl<'de> Deserialize<'de> for ModelCursor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut raw = serde_json::Value::deserialize(d)?;
        if let Some(fields) = raw.as_object_mut() {
            fields.entry("detail").or_insert_with(|| "summary".into());
        }
        // Route all actual validation through the shared cursor schema.
        serde_json::from_value(raw)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    agent: Agent,
    exec: Exec,
    cursor: ModelCursor,
    stop: Stop,
    // Initial profiles supplied complete endpoints directly in config.json.
    // Keep them addressable by their original unqualified name.
    default: String,
    models: BTreeMap<String, serde_json::Value>,
}

pub struct Config {
    pub agent: Agent,
    pub exec: Exec,
    pub cursor: Cursor,
    pub stop: Stop,
    /// Only deployments declared in models.json and inline user profiles.
    /// Credentials and model selections never synthesize catalog entries.
    pub models: BTreeMap<String, Model>,
}

impl Config {
    pub fn read(home: &Path) -> Result<Self> {
        Self::resolve(home, jsonc::read(home, "models")?)
    }

    /// Validate a proposed models.json using the same rules and inline
    /// profiles as a normal load. Editors can check references before
    /// replacing a file, without reading credentials or contacting a service.
    pub fn with_catalog(home: &Path, catalog: serde_json::Value) -> Result<Self> {
        Self::resolve(home, serde_json::from_value(catalog)?)
    }

    fn resolve(home: &Path, catalog: models::Catalog) -> Result<Self> {
        let Settings {
            mut agent,
            mut exec,
            cursor: ModelCursor(cursor),
            stop,
            default,
            models,
        } = jsonc::read(home, "config")?;
        stop.validate()?;
        // Resolve only a whole leading ~ component. It names the user's
        // profile even when CYBERHAND_HOME selects a different store. Never
        // let the launch directory choose which instructions enter a prompt.
        for (index, root) in agent.skills.iter_mut().enumerate() {
            ensure!(
                !root.to_string_lossy().contains(['\0', '\r', '\n']),
                "agent.skills[{index}] cannot contain a NUL or a line break"
            );
            if let Ok(rest) = root.strip_prefix("~") {
                // On Windows a drive prefix after ~/ would replace the
                // profile in Path::join instead of appending to it.
                ensure!(
                    !matches!(
                        rest.components().next(),
                        Some(std::path::Component::Prefix(_))
                    ),
                    "agent.skills[{index}] cannot combine ~ with a drive prefix"
                );
                let profile = env::home_dir()
                    .filter(|path| path.is_absolute())
                    .with_context(|| format!("no absolute user home for agent.skills[{index}]"))?;
                *root = profile.join(rest);
            }
            ensure!(
                root.is_absolute(),
                "agent.skills[{index}] must be an absolute directory path or start with ~/"
            );
        }
        for (name, server) in &agent.mcp {
            ensure!(
                !name.trim().is_empty() && !server.command.trim().is_empty(),
                "invalid MCP server name or command"
            );
        }
        for service in agent.search.iter().chain(agent.fetch.iter()) {
            ensure!(
                !service.base_url.is_empty()
                    && !service.api_key_env.is_empty()
                    && !service.api_key_env.contains(['=', '\0']),
                "invalid agent web service"
            );
        }
        if !default.is_empty() {
            ensure!(exec.model.is_empty(), "choose either exec.model or default");
            exec.model = default;
        }
        Ok(Self {
            agent,
            exec,
            cursor,
            stop,
            models: models::catalog(catalog, models)?,
        })
    }

    /// Never transfer an exec speed override to another provider selected
    /// with --model. A shared tier name need not have the same price.
    pub fn exec_speed<'a>(&'a self, name: Option<&str>, speed: Option<&'a str>) -> Option<&'a str> {
        speed.or_else(|| {
            self.exec
                .speed
                .as_deref()
                .filter(|_| name.is_none_or(|id| id == self.exec.model))
        })
    }

    /// Resolve the profile, then validate the requested effort against this
    /// model. A spelling error must not silently select a more expensive level.
    pub fn select<'a>(
        &'a self,
        profile: Option<&str>,
        effort: Option<&'a str>,
    ) -> Result<(&'a Model, Option<&'a str>)> {
        let name = profile.unwrap_or(&self.exec.model);
        ensure!(
            !name.is_empty(),
            "choose a model with --model or exec.model (see cyberhand models)"
        );
        let model = self
            .models
            .get(name)
            .with_context(|| format!("unknown model {name} (see cyberhand models)"))?;
        // A mode override belongs to its configured deployment. Two
        // profiles can expose the same names with different costs.
        let selected = effort
            .or(self
                .exec
                .effort
                .as_deref()
                .filter(|_| name == self.exec.model))
            .or(model.default_effort.as_deref());
        if let Some(level) = selected {
            // "none" is a selectable level on some deployments. Never
            // advertise it as the placeholder for an empty capability list.
            ensure!(
                !model.efforts.is_empty(),
                "unsupported effort for {name} (no levels declared)"
            );
            ensure!(
                model.efforts.iter().any(|s| s == level),
                "unsupported effort for {name} (available: {})",
                model.efforts.join(", ")
            );
        }
        Ok((model, selected))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    api_key: String,
}

impl Model {
    /// Read only on dispatch. A configured environment variable wins over
    /// the provider entry in auth.json. Neither file accepts shell commands.
    pub fn key(&self, home: &Path) -> Result<Option<String>> {
        if let Some(name) = &self.api_key_env {
            ensure!(
                !name.is_empty() && !name.contains(['=', '\0']),
                "invalid API key environment variable"
            );
            if let Some(key) = env::var_os(name) {
                let key = key
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("API key is not UTF-8"))?;
                ensure!(
                    !key.trim().is_empty(),
                    "configured API key environment variable is empty"
                );
                return Ok(Some(key));
            }
        }
        if !self.separate_auth {
            let mut auth: BTreeMap<String, Credential> = jsonc::read(home, "auth")?;
            if let Some(entry) = auth.remove(&self.provider) {
                ensure!(
                    !entry.api_key.trim().is_empty(),
                    "empty provider key in auth.json"
                );
                // An existing run may resolve credentials much later, e.g.
                // for a child, a stop report or a queued summary. The
                // provider editor writes the new address before its new
                // key. Check the address *after* reading the key so an old
                // worker cannot send a replacement provider's key back to
                // its retired endpoint. Inline profiles never use auth.json.
                let profile = format!("{}/{}", self.provider, self.id);
                ensure!(
                    Config::read(home)?
                        .models
                        .get(&profile)
                        .is_some_and(|current| self.same_destination(current)),
                    "model destination changed, reload settings before retrying"
                );
                return Ok(Some(entry.api_key));
            }
        }
        ensure!(
            self.api_key_env.is_none(),
            "missing API key for {} (set {}{})",
            self.provider,
            self.api_key_env.as_deref().unwrap_or_default(),
            if self.separate_auth {
                ""
            } else {
                " or use auth.json"
            }
        );
        Ok(None)
    }

    /// Check the actual wire modality before the task acquires a desktop
    /// lease. An image generator and an image reader can share a catalog.
    pub fn route(&self, input: Input, vision: Option<Vision>) -> Result<Route> {
        use Modality::*;
        self.language_api()?;
        ensure!(
            self.input.contains(&Text) && self.output.contains(&Text),
            "exec requires both text input and text output"
        );
        let route = match (input, vision.unwrap_or_default()) {
            (Input::Accessibility, _) => {
                ensure!(
                    vision.is_none(),
                    "--vision is only available for coordinate input"
                );
                Route::Accessibility
            }
            (_, Vision::Continuous) if self.supports_skydive => Route::Skydive,
            (_, Vision::Continuous) if !self.jpeg_stream_url.is_empty() => Route::LiveJpeg,
            (_, Vision::Continuous) => Route::Jpeg,
            (_, Vision::Single) => Route::Single,
            (_, Vision::OnDemand) => Route::OnDemand,
        };
        if route == Route::Skydive {
            ensure!(self.input.contains(&Video), "Skydive requires video input");
        } else if route != Route::Accessibility {
            ensure!(
                self.input.contains(&Image),
                "coordinate exec requires image input"
            );
        }
        if !matches!(route, Route::Skydive | Route::LiveJpeg) {
            ensure!(self.tools, "HTTP exec requires a model with tool calling");
        }
        Ok(route)
    }
}

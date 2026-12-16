//! Model capabilities belong to the user profile. A task chooses how often to
//! observe the desktop, never which protocol the model claims to implement.
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use reqwest::Url;
use serde::Deserialize;
use std::{
    collections::HashMap,
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub default: String,
    pub models: HashMap<String, Model>,
    pub cursor: Cursor,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Model {
    pub model: String,
    pub supports_skydive: bool,
    pub skydive_url: String,
    pub image_url: String,
    pub jpeg_stream_url: String,
    pub api_key_env: String,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Detail {
    Pointer,
    #[default]
    Name,
    Title,
    Summary,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cursor {
    pub enabled: Option<bool>,
    pub required: bool,
    pub name: String,
    pub detail: Detail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Default)]
pub enum Vision {
    #[default]
    Continuous,
    Single,
    OnDemand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Default)]
pub enum Input {
    #[default]
    Coordinate,
    Accessibility,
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

pub fn home() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("CYBERHAND_HOME").filter(|s| !s.is_empty()) {
        let path = PathBuf::from(dir);
        ensure!(path.is_absolute(), "CYBERHAND_HOME must be absolute");
        return Ok(path);
    }
    Ok(dirs::config_dir()
        .context("missing user config directory")?
        .join("cyberhand"))
}

impl Config {
    // Never read executable paths, credentials or model endpoints from an
    // untrusted project directory.
    pub fn read(home: &Path) -> Result<Self> {
        match fs::read(home.join("config.json")) {
            Ok(data) => serde_json::from_slice(&data).context("invalid user configuration"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn model(&self, profile: Option<&str>) -> Result<&Model> {
        self.models
            .get(profile.unwrap_or(&self.default))
            .filter(|m| !m.model.trim().is_empty())
            .context("select a configured model profile")
    }
}

impl Cursor {
    pub fn visible(&self, disable: bool) -> Result<bool> {
        ensure!(
            !disable || !self.required,
            "cursor.required forbids --no-cursor"
        );
        Ok(self.required || (!disable && self.enabled.unwrap_or(true)))
    }
}

impl Model {
    pub fn key(&self) -> Result<Option<String>> {
        if self.api_key_env.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            env::var(&self.api_key_env)
                .ok()
                .filter(|s| !s.is_empty())
                .context("configured API key environment variable is empty")?,
        ))
    }
    // A failed WebRTC negotiation must never silently send the same screen
    // elsewhere. Accessibility uses a text-only observation on the HTTP API.
    pub fn route(&self, input: Input, vision: Option<Vision>) -> Result<(Route, Url)> {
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
        let raw = match route {
            Route::Skydive => &self.skydive_url,
            Route::LiveJpeg => &self.jpeg_stream_url,
            _ => &self.image_url,
        };
        let url = Url::parse(raw).context("missing or invalid endpoint for the selected mode")?;
        let host = url.host_str().context("endpoint needs a host")?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "endpoint must not contain credentials, query or fragment"
        );
        let local = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|a| a.is_loopback());
        let scheme = if route == Route::LiveJpeg {
            "ws"
        } else {
            "http"
        };
        if url.scheme() != format!("{scheme}s") && !(local && url.scheme() == scheme) {
            bail!("model endpoint requires {scheme}s outside loopback")
        }
        Ok((route, url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hard_capability_and_local_policy() {
        let mut m = Model {
            image_url: "https://adapter.test/images".into(),
            ..Model::default()
        };
        assert_eq!(m.route(Input::Coordinate, None).unwrap().0, Route::Jpeg);
        m.supports_skydive = true;
        assert!(m.route(Input::Coordinate, None).is_err());
        m.skydive_url = "https://adapter.test/rtc".into();
        assert_eq!(m.route(Input::Coordinate, None).unwrap().0, Route::Skydive);
        assert_eq!(
            m.route(Input::Coordinate, Some(Vision::Single)).unwrap().0,
            Route::Single
        );
        assert_eq!(
            m.route(Input::Coordinate, Some(Vision::OnDemand))
                .unwrap()
                .0,
            Route::OnDemand
        );
        for bad in [
            "http://example.org",
            "https://x:y@example.org",
            "file:///etc/passwd",
            "https://localhost/?key=x",
            "ws://localhost",
        ] {
            m.image_url = bad.into();
            assert!(m.route(Input::Accessibility, None).is_err());
        }
        let mut c = Cursor::default();
        assert!(c.visible(false).unwrap());
        assert!(!c.visible(true).unwrap());
        c.enabled = Some(false);
        assert!(!c.visible(false).unwrap());
        c.required = true;
        assert!(c.visible(true).is_err());
        assert!(c.visible(false).unwrap());
    }
}

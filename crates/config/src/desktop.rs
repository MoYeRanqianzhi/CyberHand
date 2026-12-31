//! Desktop preferences are independent of models and their credentials.
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{env, path::PathBuf};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Detail {
    Pointer,
    #[default]
    Name,
    Title,
    Summary,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cursor {
    pub enabled: Option<bool>,
    pub required: bool,
    /// Interpolate physical travel before a gesture, independently of
    /// whether the host displays a replacement pointer.
    pub smooth: bool,
    pub name: String,
    pub detail: Detail,
}

/// Consecutive key presses, with a release between steps. The time limit
/// applies to each pair of adjacent presses, even for longer sequences.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Stop {
    pub keys: Vec<String>,
    pub interval_ms: u32,
}

impl Default for Stop {
    fn default() -> Self {
        Self {
            keys: vec!["esc".into(), "esc".into()],
            interval_ms: 400,
        }
    }
}

impl Stop {
    /// Check sequence length, timing and single-key syntax offline. Key
    /// names are resolved against the active layout when listening starts.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=32).contains(&self.keys.len()),
            "stop.keys requires 1 to 32 keys"
        );
        ensure!(self.interval_ms > 0, "stop.interval_ms must be positive");
        ensure!(
            self.keys
                .iter()
                .all(|k| !k.trim().is_empty() && !k.contains('+')),
            "stop.keys requires separate key names in press order"
        );
        Ok(())
    }
}

/// Starting or resuming a desktop task reads both policies together.
/// Pointer and display queries skip this read. Model sections are skipped
/// without opening the catalog or credentials.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DesktopSettings {
    pub cursor: Cursor,
    pub stop: Stop,
}

impl DesktopSettings {
    pub fn read(home: &std::path::Path) -> Result<Self> {
        let settings: Self = crate::jsonc::read(home, "config")?;
        settings.stop.validate()?;
        Ok(settings)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    #[default]
    Coordinate,
    Accessibility,
}

pub fn home() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("CYBERHAND_HOME").filter(|s| !s.is_empty()) {
        let path = PathBuf::from(dir);
        ensure!(path.is_absolute(), "CYBERHAND_HOME must be absolute");
        return Ok(path);
    }
    Ok(dirs::home_dir()
        .context("missing home directory")?
        .join(".cyberhand"))
}

impl Cursor {
    pub fn read(home: &std::path::Path) -> Result<Self> {
        Ok(DesktopSettings::read(home)?.cursor)
    }

    pub fn visible(&self, disable: bool) -> Result<bool> {
        ensure!(
            !disable || !self.required,
            "cursor.required forbids --no-cursor"
        );
        Ok(self.required || (!disable && self.enabled.unwrap_or(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_implicit_model_detail_defaults_to_summary() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let model = || crate::Config::read(home).map(|c| c.cursor.detail);
        assert_eq!(model()?, Detail::Summary);
        assert_eq!(Cursor::read(home)?.detail, Detail::Name);
        let path = home.join("config.jsonc");
        std::fs::write(&path, r#"{"cursor":{"name":"My helper"}}"#)?;
        assert_eq!(model()?, Detail::Summary);
        assert_eq!(Cursor::read(home)?.detail, Detail::Name);
        for (id, detail) in [
            ("name", Detail::Name),
            ("title", Detail::Title),
            ("pointer", Detail::Pointer),
            ("summary", Detail::Summary),
        ] {
            std::fs::write(
                &path,
                serde_json::json!({"cursor":{"detail":id}}).to_string(),
            )?;
            assert_eq!(model()?, detail);
            assert_eq!(Cursor::read(home)?.detail, detail);
        }
        std::fs::write(&path, r#"{"cursor":{"detail":null}}"#)?;
        assert!(model().is_err());
        Ok(())
    }

    #[test]
    fn required_cursor_cannot_be_disabled() {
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

//! Cursor presentation belongs to the desktop, independent of any model.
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
    pub name: String,
    pub detail: Detail,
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
    Ok(dirs::config_dir()
        .context("missing user config directory")?
        .join("cyberhand"))
}

impl Cursor {
    // Read only the cursor section. No model configuration or credentials
    // need to be retained by a desktop controller or a resident service.
    pub fn read(home: &std::path::Path) -> Result<Self> {
        #[derive(Deserialize)]
        struct Profile {
            #[serde(default)]
            cursor: Cursor,
        }
        match std::fs::read(home.join("config.json")) {
            Ok(bytes) => Ok(serde_json::from_slice::<Profile>(&bytes)
                .context("invalid user configuration")?
                .cursor),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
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

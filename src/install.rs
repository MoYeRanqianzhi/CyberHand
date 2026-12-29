//! Offline installation commands shared by the CLI and desktop Harness.
//! A release carries its own matching guides, even when only one program
//! is installed or the repository is unavailable.
use anyhow::{Context, Result, ensure};
use clap::{Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Command {
    /// Add ch and chh beside the installed programs without copying binaries.
    InstallAliases,
    /// Manage the bundled agent skills.
    #[command(subcommand, visible_alias = "skills")]
    Skill(Skill),
}

#[derive(Subcommand)]
pub enum Skill {
    /// Install complete skill directories without changing local edits.
    Install {
        #[arg(value_enum, default_value = "both")]
        component: Component,
        /// Parent directory for the skills (default ~/.agents/skills).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Component {
    Cli,
    Harness,
    Both,
}

impl Command {
    /// Return the aliases or destination directories that are ready for use.
    pub fn run(self) -> Result<Value> {
        match self {
            Self::InstallAliases => {
                let exe = env::current_exe()?;
                let dir = exe.parent().context("missing installation directory")?;
                Ok(json!({"aliases": crate::aliases::install(dir)?}))
            }
            Self::Skill(Skill::Install { component, dir }) => {
                let root = match dir {
                    Some(dir) => dir,
                    None => env::home_dir()
                        .context("missing home directory")?
                        .join(".agents/skills"),
                };
                Ok(json!({"skills": install_skills(&root, component)?}))
            }
        }
    }
}

// Keep the embedded set explicit. Only the public skill files below can
// be installed, and a missing reference fails the build of the crate.
macro_rules! skill {
    ($name:literal, $($path:literal),+ $(,)?) => {
        ($name, &[$(($path, include_str!(concat!("../.agents/skills/", $name, "/", $path)))),+] as &[(&str, &str)])
    };
}

// Runtime discovery and offline installation must use exactly the same
// version of each page. This manifest is also the read-only virtual root.
pub(crate) const HARNESS: (&str, &[(&str, &str)]) = skill!(
    "cyberhand-harness",
    "SKILL.md",
    "LICENSE",
    "agents/openai.yaml",
    "references/editor.md",
    "references/settings.md",
    "references/voice.md",
);

fn install_skills(root: &Path, component: Component) -> Result<Vec<PathBuf>> {
    let cli = skill!(
        "cyberhand-cli",
        "SKILL.md",
        "LICENSE",
        "agents/openai.yaml",
        "references/agent.md",
        "references/browser.md",
        "references/configuration.md",
        "references/desktop.md",
        "references/exec.md",
        "references/resident.md",
        "references/run.md",
        "references/testing.md",
    );
    let selected = match component {
        Component::Cli => &[cli][..],
        Component::Harness => &[HARNESS][..],
        Component::Both => &[cli, HARNESS][..],
    };
    fs::create_dir_all(root).with_context(|| format!("cannot create {}", root.display()))?;
    let mut installed = Vec::new();
    for &(name, files) in selected {
        let dest = root.join(name);
        if dest.try_exists()? {
            // Reinstalling the same version is harmless. Never write through
            // an existing link, or merge a new guide into a customized skill.
            ensure!(
                files
                    .iter()
                    .all(|(path, text)| fs::read(dest.join(path))
                        .is_ok_and(|b| b == text.as_bytes())),
                "{} differs from the bundled skill. Back it up or choose --dir",
                dest.display()
            );
        } else {
            // Install a complete directory at once so an agent cannot load
            // a guide before its references and license have been written.
            let stage = tempfile::tempdir_in(root)?;
            for &(path, text) in files {
                let file = stage.path().join(path);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, text)?;
            }
            fs::rename(stage.path(), &dest)
                .with_context(|| format!("cannot install {}", dest.display()))?;
        }
        installed.push(dest);
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_install_independently_and_preserve_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("custom skills");
        let cli = root.join("cyberhand-cli");
        let harness = root.join("cyberhand-harness");
        assert_eq!(
            install_skills(&root, Component::Harness)?,
            std::slice::from_ref(&harness)
        );
        assert!(!cli.exists());
        assert!(harness.join("references/voice.md").is_file());
        assert_eq!(
            install_skills(&root, Component::Cli)?,
            std::slice::from_ref(&cli)
        );
        for guide in ["desktop", "browser", "run", "testing"] {
            assert!(cli.join(format!("references/{guide}.md")).is_file());
        }
        let guide = cli.join("SKILL.md");
        assert_eq!(install_skills(&root, Component::Both)?, [cli, harness]);
        fs::write(&guide, "local edits")?;
        assert!(install_skills(&root, Component::Cli).is_err());
        assert_eq!(fs::read_to_string(guide)?, "local edits");
        Ok(())
    }
}

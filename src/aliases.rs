//! Cargo installs executable targets only. Keep the short names next to the
//! installed programs so upgrades replace their targets without changing the
//! aliases. Never edit a shell profile or replace an unrelated command.
use anyhow::{Context, Result, ensure};
use std::{env::consts::EXE_SUFFIX, fs, path::Path};

pub fn install(dir: &Path) -> Result<Vec<&'static str>> {
    let mut aliases = Vec::new();
    for (program, alias) in [("cyberhand", "ch"), ("cyberhand-harness", "chh")] {
        // Harness is optional. Running again after installing it adds chh.
        let target = format!("{program}{EXE_SUFFIX}");
        if dir.join(&target).is_file() {
            link(dir, alias, &target)
                .with_context(|| format!("cannot install {alias} in {}", dir.display()))?;
            aliases.push(alias);
        }
    }
    Ok(aliases)
}

#[cfg(unix)]
fn link(dir: &Path, alias: &str, target: &str) -> Result<()> {
    let path = dir.join(alias);
    if path.is_symlink() {
        ensure!(
            fs::read_link(path)? == Path::new(target),
            "alias already points elsewhere"
        );
    } else {
        // A relative link survives a move of the whole installation directory.
        std::os::unix::fs::symlink(target, path)?;
    }
    Ok(())
}

#[cfg(windows)]
fn link(dir: &Path, alias: &str, target: &str) -> Result<()> {
    use std::io::{ErrorKind, Write};

    // File symlinks can require elevation on Windows. Resolve the program
    // against the command file's own directory, including paths with spaces.
    for ext in ["exe", "com", "bat", "ps1"] {
        ensure!(
            !dir.join(format!("{alias}.{ext}")).try_exists()?,
            "{alias}.{ext} already exists"
        );
    }
    // PowerShell and cmd resolve .cmd through PATHEXT. Git Bash looks for
    // the literal name instead. Check both before creating either and use
    // exclusive creation so a concurrent install cannot clobber a command.
    let mut missing = Vec::new();
    for (path, command) in [
        (
            dir.join(format!("{alias}.cmd")),
            format!("@\"%~dp0{target}\" %*\r\n"),
        ),
        (
            dir.join(alias),
            format!("#!/bin/sh\nexec \"${{0%/*}}/{target}\" \"$@\"\n"),
        ),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                meta.is_file() && fs::read(&path)? == command.as_bytes(),
                "command already exists at {}",
                path.display()
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => missing.push((path, command)),
            Err(error) => return Err(error.into()),
        }
    }
    for (path, command) in missing {
        fs::File::create_new(path)?.write_all(command.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_follow_the_installed_programs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::write(dir.join(format!("cyberhand{EXE_SUFFIX}")), [])?;
        assert_eq!(install(dir)?, ["ch"]);
        fs::write(dir.join(format!("cyberhand-harness{EXE_SUFFIX}")), [])?;
        assert_eq!(install(dir)?, ["ch", "chh"]);
        assert_eq!(install(dir)?, ["ch", "chh"]);
        for (name, target) in [("ch", "cyberhand"), ("chh", "cyberhand-harness")] {
            #[cfg(unix)]
            assert_eq!(fs::read_link(dir.join(name))?, Path::new(target));
            #[cfg(windows)]
            {
                assert!(!dir.join(format!("{name}.exe")).exists());
                assert_eq!(
                    fs::read_to_string(dir.join(format!("{name}.cmd")))?,
                    format!("@\"%~dp0{target}.exe\" %*\r\n")
                );
                assert_eq!(
                    fs::read_to_string(dir.join(name))?,
                    format!("#!/bin/sh\nexec \"${{0%/*}}/{target}.exe\" \"$@\"\n")
                );
            }
        }
        Ok(())
    }

    #[test]
    fn an_existing_command_is_never_replaced() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let path = dir.join(if cfg!(windows) { "ch.cmd" } else { "ch" });
        fs::write(dir.join(format!("cyberhand{EXE_SUFFIX}")), [])?;
        fs::write(&path, "other command")?;
        assert!(install(dir).is_err());
        assert_eq!(fs::read_to_string(path)?, "other command");
        #[cfg(windows)]
        assert!(!dir.join("ch").exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_git_bash_conflict_leaves_cmd_untouched() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::write(dir.join("cyberhand.exe"), [])?;
        fs::write(dir.join("ch"), "other command")?;
        assert!(install(dir).is_err());
        assert_eq!(fs::read_to_string(dir.join("ch"))?, "other command");
        assert!(!dir.join("ch.cmd").exists());
        Ok(())
    }
}

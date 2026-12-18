//! The tray and slash picker expose the same typed actions. Keep only
//! public catalog metadata here. Changing a selection neither opens auth
//! files nor rewrites a shared (possibly commented) configuration file.
use crate::input::Task;
use anyhow::{Result, ensure};
use cyberhand_config::{Config, Modality};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Show,
    Hide,
    Help,
    Status,
    Models,
    Efforts,
    Model(String),
    Effort(String, Option<String>),
    Reload,
    Stop,
    Resume,
    Quit,
    ConfirmExit,
    Cancel,
}

#[derive(Clone, Default)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub checked: Option<bool>,
    pub command: Option<Command>,
    pub children: Vec<Item>,
}

impl Item {
    pub fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            command: Some(command),
            ..Self::default()
        }
    }

    fn choice(label: String, hint: String, command: Command, checked: bool) -> Self {
        Self {
            hint,
            checked: Some(checked),
            ..Self::new(label, command)
        }
    }
}

#[derive(Clone)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Item>,
    pub task: Task,
}

struct Profile {
    name: String,
    levels: Vec<String>,
    default: Option<String>,
}

#[derive(Default)]
pub struct Controls {
    profiles: BTreeMap<String, Profile>,
    selected: String,
    level: Option<String>,
    pub chinese: bool,
    pub available: bool,
    pub failed: bool,
}

impl Controls {
    pub fn tr<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.chinese { zh } else { en }
    }

    // Resolve everything before committing a reload. An invalid edit on
    // disk must not partially replace a valid model/effort pair in memory.
    pub fn reload(&mut self) -> Result<()> {
        let result = cyberhand_config::home().and_then(|home| self.load(&home));
        self.failed = result.is_err();
        result
    }

    fn load(&mut self, home: &Path) -> Result<()> {
        let config = Config::read(home)?;
        let profiles = config
            .models
            .into_iter()
            .filter(|(_, m)| {
                m.tools && m.input.contains(&Modality::Text) && m.output.contains(&Modality::Text)
            })
            .map(|(id, m)| {
                (
                    id,
                    Profile {
                        name: m.name,
                        levels: m.efforts,
                        default: m.default_effort,
                    },
                )
            })
            .collect();
        let mut next = Self {
            profiles,
            ..Default::default()
        };
        let id = config.agent.model;
        if !id.is_empty() {
            next.model(&id)?;
            if let Some(level) = config.agent.effort {
                next.effort(&id, Some(level))?;
            }
        }
        self.profiles = next.profiles;
        self.selected = next.selected;
        self.level = next.level;
        Ok(())
    }

    pub fn model(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.profiles.contains_key(id),
            "unknown or incompatible main model"
        );
        if self.selected != id {
            // Even identically spelled effort names can have different
            // costs at another provider. Always start at its own default.
            self.selected = id.into();
            self.level = None;
        }
        Ok(())
    }

    pub fn effort(&mut self, id: &str, level: Option<String>) -> Result<()> {
        // A native menu can outlive a reload or a switch from the keyboard.
        ensure!(
            self.selected == id
                && self
                    .profiles
                    .get(id)
                    .is_some_and(|m| !m.levels.is_empty()
                        && level.as_ref().is_none_or(|l| m.levels.contains(l))),
            "unsupported effort"
        );
        self.level = level;
        Ok(())
    }

    fn current(&self) -> &str {
        if self.selected.is_empty() {
            self.tr("未选择", "Not selected")
        } else {
            &self.selected
        }
    }

    fn level(&self) -> &str {
        self.level
            .as_deref()
            .or_else(|| self.profiles.get(&self.selected)?.default.as_deref())
            .unwrap_or(self.tr("默认", "Default"))
    }

    fn task(&self, task: Task) -> &str {
        match task {
            Task::Idle => self.tr("空闲", "Idle"),
            Task::Running => self.tr("执行中", "Running"),
            Task::Stopped => self.tr("已停止", "Stopped"),
        }
    }

    pub fn status(&self, task: Task) -> String {
        format!(
            "{}  ·  {}  ·  {}",
            self.task(task),
            self.current(),
            self.level()
        )
    }

    pub fn models(&self) -> Vec<Item> {
        self.profiles
            .iter()
            .map(|(id, p)| {
                Item::choice(
                    clean(id),
                    clean(&p.name),
                    Command::Model(id.clone()),
                    *id == self.selected,
                )
            })
            .collect()
    }

    pub fn efforts(&self) -> Vec<Item> {
        let Some(m) = self
            .profiles
            .get(&self.selected)
            .filter(|m| !m.levels.is_empty())
        else {
            return vec![];
        };
        let mut items = vec![Item::choice(
            self.tr("使用模型默认值", "Model default").into(),
            m.default.clone().unwrap_or_default(),
            Command::Effort(self.selected.clone(), None),
            self.level.is_none(),
        )];
        items.extend(m.levels.iter().map(|level| {
            Item::choice(
                clean(level),
                String::new(),
                Command::Effort(self.selected.clone(), Some(level.clone())),
                self.level.as_ref() == Some(level),
            )
        }));
        items
    }

    pub fn no_effort(&self) -> &str {
        if self.selected.is_empty() {
            self.tr(
                "请先用 /model 选择主模型",
                "Select a model with /model first",
            )
        } else {
            self.tr(
                "该模型不支持调整思考强度",
                "This model has no effort levels",
            )
        }
    }

    pub fn commands(&self, task: Task) -> Vec<Item> {
        use Command::*;
        let mut items = vec![
            ("model", self.tr("切换主模型", "Main model"), Models),
            ("effort", self.tr("思考强度", "Reasoning effort"), Efforts),
            ("status", self.tr("查看当前状态", "Show status"), Status),
            (
                "reload",
                self.tr("重新读取配置", "Reload configuration"),
                Reload,
            ),
        ];
        match task {
            Task::Running => items.push(("stop", self.tr("停止任务", "Stop task"), Stop)),
            Task::Stopped => items.push(("resume", self.tr("继续任务", "Resume task"), Resume)),
            Task::Idle => {}
        }
        if self.available {
            items.push(("hide", self.tr("收起输入框", "Hide input"), Hide));
        }
        items.extend([
            ("help", self.tr("查看指令", "List commands"), Help),
            ("quit", self.tr("退出程序", "Quit Harness"), Quit),
        ]);
        items
            .into_iter()
            .map(|(name, hint, command)| Item {
                hint: hint.into(),
                ..Item::new(format!("/{name}"), command)
            })
            .collect()
    }

    pub fn menu(&self, task: Task, visible: bool) -> Menu {
        use Command::*;
        let title = format!("CyberHand  ·  {}", clean(&self.status(task)));
        let mut items = vec![
            Item::new(self.tr("打开输入框", "Show input"), Show),
            Item {
                label: format!(
                    "{}    {}",
                    self.tr("主模型", "Model"),
                    clean(self.current())
                ),
                children: self.models(),
                ..Item::default()
            },
            Item {
                label: format!(
                    "{}    {}",
                    self.tr("思考强度", "Effort"),
                    clean(self.level())
                ),
                children: self.efforts(),
                ..Item::default()
            },
        ];
        if visible {
            items.push(Item::new(self.tr("收起输入框", "Hide input"), Hide));
        }
        for item in self.commands(task) {
            if let Some(command @ (Status | Reload | Help | Stop | Resume | Quit)) = item.command {
                items.push(Item::new(item.hint, command));
            }
        }
        Menu { title, items, task }
    }
}

// Menu labels cross UTF-16 and D-Bus boundaries. Only the displayed string
// is sanitized, never the actual profile id sent back by a selection.
fn clean(value: &str) -> String {
    value
        .chars()
        .take(200)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn main_catalog_is_independent_of_exec_and_credentials() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.jsonc"),
            r#"{ // no main model
            "exec":{"model":"test/a","effort":"fast"},}"#,
        )
        .unwrap();
        fs::write(home.join("auth.json"), "unreadable credentials").unwrap();
        fs::write(
            home.join("models.json"),
            r#"{"providers":{"test":{"models":[
            {"id":"a","efforts":["fast","slow"],"default_effort":"slow"},
            {"id":"b","efforts":["fast"]},
            {"id":"generator","output":["image"]},{"id":"none","tools":false}
        ]}}}"#,
        )
        .unwrap();
        let mut c = Controls::default();
        c.load(home).unwrap();
        assert!(c.selected.is_empty());
        assert!(!c.profiles.contains_key("test/generator"));
        assert!(!c.profiles.contains_key("test/none"));
        c.model("test/a").unwrap();
        assert_eq!(c.level(), "slow");
        c.effort("test/a", Some("fast".into())).unwrap();
        assert_eq!(
            c.menu(Task::Idle, true).items[2].children[1].checked,
            Some(true)
        );
        c.model("test/b").unwrap();
        assert!(c.level.is_none());
        assert!(c.effort("test/a", Some("fast".into())).is_err());
        assert!(c.effort("test/b", Some("slow".into())).is_err());
        fs::write(
            home.join("config.jsonc"),
            r#"{"agent":{"model":"test/a","effort":"fast"}}"#,
        )
        .unwrap();
        c.load(home).unwrap();
        assert_eq!(c.level(), "fast");
        fs::write(
            home.join("config.jsonc"),
            r#"{"agent":{"model":"test/b","effort":"bad"}}"#,
        )
        .unwrap();
        assert!(c.load(home).is_err());
        assert_eq!(c.selected, "test/a");
        assert_eq!(c.level(), "fast");
    }
}

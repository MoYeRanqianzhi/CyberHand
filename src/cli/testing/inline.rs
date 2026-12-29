//! Inline accessibility baselines and generated callbacks belong to a
//! collected module. Page text cannot select a file or a source range.
//! Retain changes until all workers have retired, then emit one revision
//! per source file, even when a case ran in several projects.
use super::{config::Options, report, source};
use crate::{
    agent::files,
    config::FileAccess,
    script::{SOURCE_BYTES, Source},
};
use anyhow::{Context, Result, bail, ensure};
use oxc_ast::{AstKind, ast::Argument};
use oxc_span::{GetSpan, Span};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(super) enum Method {
    #[default]
    Patch,
    Overwrite,
    #[serde(rename = "3way")]
    #[value(name = "3way")]
    ThreeWay,
}

#[derive(Clone, Copy)]
pub(super) struct Literal {
    perform: bool,
    call: Span,
    argument: Span,
    missing: bool,
}

impl Literal {
    /// Locate only a static task literal followed by an optional inline
    /// function. An identifier may be shared by many calls and must not
    /// be replaced with generated code at any of those call sites.
    pub(super) fn perform(source: &Source, literals: &[Self], request: &Value) -> Result<Self> {
        let at = offset(&source.text, &request["_site"])
            .context("missing page.perform source location")?;
        let literal = literals
            .iter()
            .filter(|item| {
                item.perform && (item.call.start as usize..item.call.end as usize).contains(&at)
            })
            .min_by_key(|item| item.call.size())
            .context(
                "generation requires page.perform with a literal task and optional inline callback",
            )?;
        Ok(*literal)
    }

    pub(super) fn missing(self) -> bool {
        self.missing
    }

    pub(super) fn from_node(node: AstKind<'_>) -> Option<Self> {
        let AstKind::CallExpression(call) = node else {
            return None;
        };
        let member = call.callee.get_member_expr()?;
        let method = member.static_property_name()?.as_str()?;
        let argument = call.arguments.first()?;
        if method == "perform" {
            match argument {
                Argument::StringLiteral(_) => (),
                Argument::TemplateLiteral(t) if t.expressions.is_empty() => (),
                _ => return None,
            }
            let after = argument.span().end;
            let (span, missing) = match call.arguments.as_slice() {
                [_] => (Span::new(after, after), true),
                [
                    _,
                    callback @ (Argument::ArrowFunctionExpression(_)
                    | Argument::FunctionExpression(_)),
                ] => (callback.span(), false),
                _ => return None,
            };
            return Some(Self {
                call: call.callee.span(),
                argument: span,
                missing,
                perform: true,
            });
        }
        if method != "toMatchAriaSnapshot" {
            return None;
        }
        let missing = match argument {
            Argument::StringLiteral(s) => s.value.as_str()?.trim().is_empty(),
            Argument::TemplateLiteral(t) if t.expressions.is_empty() => {
                t.quasis.first()?.value.cooked?.as_str()?.trim().is_empty()
            }
            _ => return None,
        };
        Some(Self {
            perform: false,
            call: call.callee.span(),
            argument: argument.span(),
            missing,
        })
    }
}

struct File {
    original: String,
    replacements: BTreeMap<(usize, usize), String>,
}

#[derive(Default)]
pub(super) struct Revisions {
    files: BTreeMap<PathBuf, File>,
    bytes: usize,
    conflict: bool,
}

fn offset(text: &str, site: &Value) -> Option<usize> {
    let line = site["line"].as_u64()?.checked_sub(1)? as usize;
    let mut column = site["column"].as_u64()?.checked_sub(1)? as usize;
    let start = if line == 0 {
        0
    } else {
        text.match_indices('\n').nth(line - 1)?.0 + 1
    };
    for (at, ch) in text[start..].char_indices() {
        if column == 0 {
            return Some(start + at);
        }
        if ch == '\n' {
            break;
        }
        column = column.checked_sub(ch.len_utf16())?;
    }
    None
}

impl Revisions {
    pub(super) fn record(
        &mut self,
        options: &Options,
        source: &Source,
        literals: &[Literal],
        p: &Value,
    ) -> Result<Value> {
        use crate::agent::browser::SnapshotUpdate;
        let at = offset(&source.text, &p["_site"]).with_context(|| {
            format!(
                "invalid inline snapshot position {}:{}:{}",
                source.file, p["_site"]["line"], p["_site"]["column"]
            )
        })?;
        let literal = literals
            .iter()
            .filter(|item| {
                !item.perform && (item.call.start as usize..item.call.end as usize).contains(&at)
            })
            .min_by_key(|item| item.call.size())
            .with_context(|| {
                format!(
                    "expected a literal toMatchAriaSnapshot argument at {}:{}:{}",
                    source.file, p["_site"]["line"], p["_site"]["column"]
                )
            })?;
        let review = matches!(options.update_snapshots, SnapshotUpdate::Default);
        ensure!(
            match options.update_snapshots {
                SnapshotUpdate::None => false,
                SnapshotUpdate::Default | SnapshotUpdate::Missing => literal.missing,
                SnapshotUpdate::All | SnapshotUpdate::Changed => true,
            },
            "inline snapshot updates are disabled"
        );
        let path = Path::new(&source.file);
        let relative = path.strip_prefix(&options.root)?;
        let text = p["text"]
            .as_str()
            .context("expected accessibility snapshot")?;
        ensure!(text.len() <= SOURCE_BYTES, "inline snapshot too large");
        let start = literal.argument.start as usize;
        let line = source.text[..start].rsplit('\n').next().unwrap();
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        let newline = if source.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        // Quote for a JavaScript template, regardless of the quotes in
        // the previous argument. Interpolation must stay ordinary text.
        let mut value = String::from("`");
        for line in text.lines() {
            value.push_str(newline);
            value.push_str(indent);
            value.push_str("  ");
            value.push_str(
                &line
                    .replace('\\', "\\\\")
                    .replace('`', "\\`")
                    .replace("${", "\\${"),
            );
            ensure!(value.len() <= SOURCE_BYTES, "inline snapshot too large")
        }
        value.push_str(newline);
        value.push_str(indent);
        value.push('`');
        self.insert(options, source, literal.argument, value)?;
        Ok(
            json!({"result":{"updated":!review,"review":review,"missing":literal.missing,
            "created":literal.missing,"file":relative}}),
        )
    }

    pub(super) fn perform(
        &mut self,
        options: &Options,
        source: &Source,
        site: Literal,
        code: &[String],
    ) -> Result<()> {
        let before = &source.text[..site.argument.start as usize];
        let line = before.rsplit('\n').next().unwrap();
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        let newline = if source.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mut value = String::new();
        if site.missing {
            value.push_str(", ");
        }
        value.push_str("async page => {");
        for action in code {
            value.push_str(newline);
            value.push_str(indent);
            value.push_str("  await ");
            value.push_str(action);
            value.push(';');
            ensure!(value.len() <= SOURCE_BYTES, "generated function too large");
        }
        value.push_str(newline);
        value.push_str(indent);
        value.push('}');
        self.insert(options, source, site.argument, value)
    }

    fn insert(
        &mut self,
        options: &Options,
        source: &Source,
        span: Span,
        value: String,
    ) -> Result<()> {
        let path = Path::new(&source.file);
        let relative = path.strip_prefix(&options.root)?;
        let (start, end) = (span.start as usize, span.end as usize);
        let size = self.bytes
            + value.len()
            + if self.files.contains_key(path) {
                0
            } else {
                source.text.len()
            };
        ensure!(size <= 16 << 20, "too many test source changes");
        let file = self.files.entry(path.to_owned()).or_insert_with(|| File {
            original: source.text.clone(),
            replacements: BTreeMap::new(),
        });
        // A callback replacement may enclose another edit. Never apply
        // overlapping ranges, even if the two edits came from different
        // workers or one inserts text without consuming the old bytes.
        let same = file.replacements.get(&(start, end));
        let conflict = match same {
            Some(existing) => existing != &value,
            None => file
                .replacements
                .iter()
                .any(|(&(a, b), _)| a < end && start < b),
        };
        if file.original != source.text || conflict {
            self.conflict = true;
            bail!("conflicting test source edits in {}", relative.display());
        }
        if same.is_none() {
            file.replacements.insert((start, end), value);
            self.bytes = size;
        }
        Ok(())
    }

    pub(super) fn publish(self, options: &Options, base: &Path) -> Result<Value> {
        if self.conflict || self.files.is_empty() {
            return Ok(Value::Null);
        }
        let mut patch = String::new();
        let mut paths = vec![];
        let mut pending = vec![];
        for (path, file) in self.files {
            let relative = path
                .strip_prefix(&options.root)?
                .to_str()
                .context("invalid source path")?;
            #[cfg(unix)]
            ensure!(!relative.contains('\\'), "ambiguous patch path");
            ensure!(!relative.contains(['\n', '\r', '\t']), "invalid patch path");
            let (dest, mut original) =
                files::browser_input(&options.root, FileAccess::Workspace, relative)?;
            ensure!(path == dest, "source path changed during testing");
            let mut current = String::new();
            Read::by_ref(&mut original)
                .take(SOURCE_BYTES as u64 + 1)
                .read_to_string(&mut current)?;
            ensure!(
                current == file.original,
                "source changed during testing: {relative}"
            );
            let mut text = current.clone();
            for ((start, end), replacement) in file.replacements.into_iter().rev() {
                text.replace_range(start..end, &replacement);
            }
            if text == current {
                continue;
            }
            ensure!(text.len() <= SOURCE_BYTES, "updated source exceeds 128 KiB");
            let (first, old, new) = changed_lines(&current, &text);
            let mut replacement = String::new();
            match options.source_method {
                Method::Patch => {
                    let root = path
                        .ancestors()
                        .skip(1)
                        .find(|dir| dir.join(".git").exists())
                        .unwrap_or(&options.root);
                    let name = path
                        .strip_prefix(root)?
                        .to_str()
                        .context("invalid patch path")?
                        .replace('\\', "/");
                    // Git accepts C-quoted paths. Escape separators and
                    // quotes without changing the contents of the hunk.
                    let a = serde_json::to_string(&format!("a/{name}"))?;
                    let b = serde_json::to_string(&format!("b/{name}"))?;
                    patch.push_str(&format!("diff --git {a} {b}\n--- {a}\n+++ {b}\n"));
                    hunk(&mut patch, &current, first, old, new);
                }
                Method::Overwrite => replacement = text,
                Method::ThreeWay => {
                    let newline = if current.contains("\r\n") {
                        "\r\n"
                    } else {
                        "\n"
                    };
                    replacement.push_str(&current[..first]);
                    for part in [
                        "<<<<<<< current",
                        old,
                        "=======",
                        new,
                        ">>>>>>> updated snapshot",
                    ] {
                        replacement.push_str(part);
                        if !part.ends_with('\n') {
                            replacement.push_str(newline)
                        }
                    }
                    replacement.push_str(&current[first + old.len()..]);
                }
            }
            if !replacement.is_empty() {
                let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
                staged.write_all(replacement.as_bytes())?;
                staged
                    .as_file()
                    .set_permissions(original.metadata()?.permissions())?;
                staged.flush()?;
                pending.push((staged, dest, current));
            }
            paths.push(relative.to_owned());
        }
        if paths.is_empty() {
            return Ok(Value::Null);
        }
        let mut result = json!({"method":options.source_method,"files":paths});
        if !patch.is_empty() {
            let path = report::publish(
                &options.root,
                &base.join("rebaselines.patch"),
                patch.as_bytes(),
            )?;
            // Git for Windows treats a verbatim drive prefix as a UNC
            // host. Keep the canonical path for IO and report a drive
            // path when the platform can represent it unambiguously.
            #[cfg(windows)]
            let path = path
                .to_str()
                .and_then(|p| p.strip_prefix(r"\\?\"))
                .filter(|p| Path::new(p).is_absolute())
                .map(PathBuf::from)
                .unwrap_or(path);
            result["patch"] = json!(path);
        }
        for (file, path, expected) in pending {
            ensure!(
                source::read(&path)? == expected,
                "source changed during testing: {}",
                path.display()
            );
            file.persist(path)?;
        }
        Ok(result)
    }
}

// All edits are known spans. Strip common whole lines from both ends
// without running a quadratic diff on arbitrary source text.
fn changed_lines<'a>(old: &'a str, new: &'a str) -> (usize, &'a str, &'a str) {
    let first = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum::<usize>();
    let last = old[first..]
        .split_inclusive('\n')
        .rev()
        .zip(new[first..].split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum::<usize>();
    (
        first,
        &old[first..old.len() - last],
        &new[first..new.len() - last],
    )
}

fn hunk(patch: &mut String, original: &str, first: usize, old: &str, new: &str) {
    let head = &original[..first];
    let start = head
        .match_indices('\n')
        .rev()
        .nth(3)
        .map_or(0, |(pos, _)| pos + 1);
    let before = &head[start..];
    let rest = &original[first + old.len()..];
    let after = &rest[..rest
        .match_indices('\n')
        .nth(2)
        .map_or(rest.len(), |(pos, _)| pos + 1)];
    let line = head[..start].lines().count() + 1;
    let context = before.lines().count() + after.lines().count();
    patch.push_str(&format!(
        "@@ -{line},{} +{line},{} @@\n",
        context + old.lines().count(),
        context + new.lines().count()
    ));
    for (prefix, text) in [(' ', before), ('-', old), ('+', new), (' ', after)] {
        for line in text.split_inclusive('\n') {
            patch.push(prefix);
            patch.push_str(line);
            if !line.ends_with('\n') {
                patch.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
}

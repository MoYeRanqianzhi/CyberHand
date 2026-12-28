//! Build deterministic groups before allocating worker slots. The file
//! walk skips links and never descends into repository or package data.
use super::{
    Args, collect,
    config::{Options, Project},
    source,
};
use anyhow::{Context, Result, ensure};
use globset::GlobBuilder;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

pub(super) struct Group {
    pub project: usize,
    pub name: String,
    pub file: PathBuf,
    pub relative: String,
    pub code: Rc<source::Program>,
    pub repeat: usize,
    pub cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Declaration {
    id: usize,
    path: Vec<String>,
    location: Value,
    only: bool,
    tags: Vec<String>,
    annotations: Vec<Value>,
    mode: Option<String>,
    suite: Option<usize>,
    skip: Option<String>,
    timeout: Option<u32>,
    retries: Option<usize>,
}

pub(super) struct Case {
    decl: Rc<Declaration>,
    pub key: String,
    pub timeout: u64,
    pub retries: usize,
}

impl Case {
    pub fn serial(&self) -> Option<usize> {
        self.decl
            .suite
            .filter(|_| self.decl.mode.as_deref() == Some("serial"))
    }
    pub fn id(&self) -> usize {
        self.decl.id
    }
    pub fn path(&self) -> &[String] {
        &self.decl.path
    }
    pub fn skip(&self) -> Option<&str> {
        self.decl.skip.as_deref()
    }
    pub fn title(&self) -> &str {
        self.path().last().unwrap()
    }
}

impl Group {
    pub fn describe(&self, case: &Case) -> Value {
        let row = &case.decl;
        let mut path = vec![self.relative.as_str()];
        path.extend(row.path.iter().map(String::as_str));
        json!({"testId":case.key,"title":case.title(),"titlePath":path,
            "project":self.name,"file":row.location["file"],"line":row.location["line"],"column":row.location["column"],
            "tags":row.tags,"annotations":row.annotations,"repeatEachIndex":self.repeat,
            "timeout":case.timeout,"retries":case.retries,"skip":row.skip,"only":row.only})
    }
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn files(root: &Path, output: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![root.to_owned()];
    let mut files = vec![];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let path = item.path();
            let ty = item.file_type()?;
            if ty.is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if item.metadata()?.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
                {
                    continue;
                }
            }
            if ty.is_dir() {
                if path != output
                    && !matches!(
                        item.file_name().to_str(),
                        Some(".git" | ".worktrees" | "node_modules" | "target")
                    )
                {
                    dirs.push(path)
                }
            } else if ty.is_file()
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("js" | "ts" | "cjs" | "mjs" | "cts" | "mts")
                )
            {
                files.push(path)
            }
        }
    }
    files.sort();
    Ok(files)
}

fn regex(text: &str, flags: &str) -> Result<Regex> {
    Ok(RegexBuilder::new(text)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .build()?)
}

// Globset compiles its patterns for arbitrary path bytes. A test title
// or JS regular expression uses the UTF-8 matcher instead.
enum Pattern {
    Glob(globset::GlobMatcher),
    Text(Regex),
}

fn patterns(values: &Value, glob: bool) -> Result<Vec<Pattern>> {
    let mut result = vec![];
    if values.is_null() {
        return Ok(result);
    }
    for value in values
        .as_array()
        .map_or(std::slice::from_ref(values), Vec::as_slice)
    {
        result.push(if let Some(s) = value.as_str() {
            if glob {
                let pattern = if s.starts_with("**/") {
                    s.to_owned()
                } else {
                    format!("**/{s}")
                };
                Pattern::Glob(
                    GlobBuilder::new(&pattern)
                        .literal_separator(true)
                        .case_insensitive(true)
                        .build()?
                        .compile_matcher(),
                )
            } else {
                Pattern::Text(regex(s, "")?)
            }
        } else {
            Pattern::Text(regex(
                value["$regex"]
                    .as_str()
                    .context("expected a pattern or regular expression")?,
                value["flags"].as_str().unwrap_or(""),
            )?)
        });
    }
    Ok(result)
}

fn matches_any(patterns: &[Pattern], text: &str) -> bool {
    patterns.iter().any(|pattern| match pattern {
        Pattern::Glob(glob) => glob.is_match(text),
        Pattern::Text(regex) => regex.is_match(text),
    })
}

struct Filter {
    file: Regex,
    line: Option<usize>,
    column: Option<usize>,
}

fn location(text: &str) -> (&str, Option<usize>, Option<usize>) {
    let split = |s: &str| {
        s.rsplit_once(':')
            .and_then(|(_, n)| n.parse::<usize>().ok())
    };
    let Some(last) = split(text) else {
        return (text, None, None);
    };
    let (left, _) = text.rsplit_once(':').unwrap();
    if let Some(line) = split(left) {
        (left.rsplit_once(':').unwrap().0, Some(line), Some(last))
    } else {
        (left, Some(last), None)
    }
}

impl Filter {
    fn parse(text: &str) -> Result<Self> {
        let (name, line, column) = location(text);
        let file = if Path::new(name).exists() {
            regex(
                &regex::escape(&slash(&Path::new(name).canonicalize()?)),
                "i",
            )?
        } else {
            regex(name, "i")?
        };
        Ok(Self { file, line, column })
    }
    fn accepts(&self, file: &str, decl: &Declaration) -> bool {
        self.file.is_match(file)
            && self.line.is_none_or(|v| decl.location["line"] == v)
            && self.column.is_none_or(|v| decl.location["column"] == v)
    }
}

struct Selection {
    project: Option<String>,
    file: String,
    path: Vec<String>,
}

impl Selection {
    fn read(path: Option<&Path>) -> Result<Vec<Self>> {
        let mut result = vec![];
        if let Some(path) = path {
            for line in source::read(path)?
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
            {
                let mut parts = line.split(['›', '>']).map(str::trim);
                let mut first = parts.next().unwrap();
                let project = if first.starts_with('[') && first.ends_with(']') {
                    let project = first[1..first.len() - 1].to_owned();
                    first = parts.next().context("missing file in test list")?;
                    Some(project)
                } else {
                    None
                };
                result.push(Self {
                    project,
                    file: location(first).0.replace('\\', "/"),
                    path: parts.map(str::to_owned).collect(),
                })
            }
        }
        Ok(result)
    }
    fn accepts(&self, name: &str, file: &str, decl: &Declaration) -> bool {
        self.project.as_ref().is_none_or(|s| s == name)
            && Path::new(file).ends_with(&self.file)
            && decl.path.starts_with(&self.path)
    }
}

struct Filters {
    files: Vec<Filter>,
    include: Vec<Selection>,
    exclude: Vec<Selection>,
    failed: Option<BTreeSet<String>>,
    grep: Vec<Pattern>,
    invert: Vec<Pattern>,
}

impl Filters {
    fn new(args: &Args, options: &Options) -> Result<Self> {
        let failed = if args.last_failed {
            let (_, file) = crate::agent::files::browser_input(
                &options.root,
                crate::config::FileAccess::Workspace,
                options.last_run.to_str().context("invalid last run path")?,
            )?;
            let index: Value = serde_json::from_reader(std::io::Read::take(file, 1 << 20))?;
            Some(serde_json::from_value(index["failedTests"].clone())?)
        } else {
            None
        };
        Ok(Self {
            files: args
                .filters
                .iter()
                .map(|s| Filter::parse(s))
                .collect::<Result<_>>()?,
            include: Selection::read(args.test_list.as_deref())?,
            exclude: Selection::read(args.test_list_invert.as_deref())?,
            failed,
            grep: patterns(&json!(args.grep), false)?,
            invert: patterns(&json!(args.grep_invert), false)?,
        })
    }
    fn accepts(&self, name: &str, file: &str, decl: &Declaration, title: &str) -> bool {
        (self.files.is_empty() || self.files.iter().any(|f| f.accepts(file, decl)))
            && (self.include.is_empty() || self.include.iter().any(|s| s.accepts(name, file, decl)))
            && !self.exclude.iter().any(|s| s.accepts(name, file, decl))
            && (self.grep.is_empty() || matches_any(&self.grep, title))
            && !matches_any(&self.invert, title)
    }
}

impl Project {
    fn case(&self, decl: Rc<Declaration>, file: &str, repeat: usize) -> Result<Case> {
        // A stable identifier makes last-failed and reports independent
        // of execution order, process IDs and output directory names.
        let key = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(&self.name, file, repeat, &decl.path))?)
        );
        let timeout = decl.timeout.map_or(self.timeout, u64::from);
        let retries = decl.retries.unwrap_or(self.retries);
        ensure!(retries <= 100, "at most 100 retries per test");
        Ok(Case {
            decl,
            key,
            timeout,
            retries,
        })
    }
}

pub(super) async fn plan(args: &Args, options: &Options) -> Result<Vec<Group>> {
    let filters = Filters::new(args, options)?;
    let mut plan = vec![];
    let mut cache = BTreeMap::<PathBuf, (Rc<source::Program>, Vec<Rc<Declaration>>)>::new();
    let mut only = false;
    let mut total = 0;
    let default_pattern = Regex::new(r"(?i)\.(test|spec)\.[cm]?[jt]s$")?;
    for (index, project) in options
        .projects
        .iter()
        .enumerate()
        .filter(|(_, p)| p.included)
    {
        let row = &project.settings;
        let matches = if row["testMatch"].is_null() {
            vec![Pattern::Text(default_pattern.clone())]
        } else {
            patterns(&row["testMatch"], true)?
        };
        let ignore = patterns(&row["testIgnore"], true)?;
        let grep = patterns(&row["grep"], false)?;
        let invert = patterns(&row["grepInvert"], false)?;
        let selected = project.selected && !project.teardown;
        for path in files(&project.directory, &options.root.join(&options.output))? {
            let name = slash(&path);
            if !matches_any(&matches, &name)
                || matches_any(&ignore, &name)
                || selected
                    && !filters.files.is_empty()
                    && !filters.files.iter().any(|f| f.file.is_match(&name))
            {
                continue;
            }
            let relative = slash(path.strip_prefix(&project.directory)?);
            if !cache.contains_key(&path) {
                let code = source::module(&options.root, &path)?;
                let value = collect(&code, false)
                    .await
                    .with_context(|| format!("collecting {relative}"))?;
                let declarations: Vec<Declaration> = serde_json::from_value(value)?;
                for (n, d) in declarations.iter().enumerate() {
                    ensure!(
                        d.id == n && !d.path.is_empty() && d.location["line"].is_number(),
                        "invalid test registration"
                    )
                }
                cache.insert(
                    path.clone(),
                    (
                        Rc::new(code),
                        declarations.into_iter().map(Rc::new).collect(),
                    ),
                );
            }
            let (code, decls) = &cache[&path];
            let mut enabled = vec![];
            for decl in decls {
                if decl.only {
                    ensure!(!options.forbid_only, ".only is forbidden in {relative}");
                    only |= selected;
                }
                let title = format!(
                    "{} {} {} {}",
                    project.name,
                    relative,
                    decl.path.join(" "),
                    decl.tags.join(" ")
                );
                if (!grep.is_empty() && !matches_any(&grep, &title))
                    || matches_any(&invert, &title)
                    || selected && !filters.accepts(&project.name, &name, decl, &title)
                {
                    continue;
                }
                enabled.push(decl)
            }
            for repeat in 0..project.repeat {
                let mut previous = None;
                for &decl in &enabled {
                    let case = project.case(decl.clone(), &relative, repeat)?;
                    if selected
                        && filters
                            .failed
                            .as_ref()
                            .is_some_and(|set| !set.contains(&case.key))
                    {
                        continue;
                    }
                    total += 1;
                    ensure!(total <= 10000, "select at most 10000 tests per invocation");
                    let parallel = decl.mode.as_deref() == Some("parallel")
                        || (decl.mode.is_none() && row["fullyParallel"] == true);
                    // Serial groups in a default file share its worker.
                    // Their retry boundary is narrower than the file.
                    let key = parallel.then_some(decl.id);
                    if previous != Some(key) {
                        plan.push(Group {
                            project: index,
                            name: project.name.clone(),
                            file: path.clone(),
                            relative: relative.clone(),
                            code: code.clone(),
                            repeat,
                            cases: vec![],
                        });
                        previous = Some(key);
                    }
                    plan.last_mut().unwrap().cases.push(case);
                }
            }
        }
    }
    if only {
        for group in &mut plan {
            let project = &options.projects[group.project];
            if project.selected && !project.teardown {
                group.cases.retain(|c| c.decl.only)
            }
        }
        plan.retain(|g| !g.cases.is_empty())
    }
    if let Some(seed) = options.seed {
        plan.sort_by_cached_key(|g| {
            (
                g.project,
                Sha256::digest(format!("{seed}:{}", g.cases[0].key)),
            )
        })
    }
    if let Some((i, n)) = options.shard {
        let mut cursor = 0;
        let total = plan
            .iter()
            .filter(|g| {
                options.projects[g.project].selected && !options.projects[g.project].teardown
            })
            .map(|g| g.cases.len())
            .sum::<usize>();
        let boundary = |k: usize| total / n * k + k.min(total % n);
        let range = boundary(i - 1)..boundary(i);
        plan.retain(|g| {
            if !options.projects[g.project].selected || options.projects[g.project].teardown {
                return true;
            }
            let start = cursor;
            cursor += g.cases.len();
            range.contains(&start)
        });
    }
    Ok(plan)
}

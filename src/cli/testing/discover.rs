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
    locks: Vec<String>,
    annotations: Vec<Value>,
    mode: Option<String>,
    modes: Vec<Option<String>>,
    suite: Option<usize>,
    skip: Option<String>,
    timeout: Option<u32>,
    retries: Option<Retries>,
}

pub(super) struct Case {
    decl: Rc<Declaration>,
    // Dependencies run as whole projects, even when a CLI filter
    // selected only some cases from the same project directly.
    selected: bool,
    // One declaration can be shared by several projects and repeats.
    // Preprocessing belongs to this scheduled case alone.
    mark: Option<Value>,
    pub key: String,
    pub timeout: u64,
    pub retries: Retries,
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
        self.decl.skip.as_deref().or_else(|| {
            self.mark
                .as_ref()?
                .get("type")?
                .as_str()
                .filter(|s| *s != "fail")
        })
    }
    pub fn modes(&self) -> &[Option<String>] {
        &self.decl.modes
    }
    pub fn mark(&mut self, value: Value) -> bool {
        if value["type"] == "exclude" {
            return false;
        }
        self.mark = Some(value);
        true
    }
    pub fn title(&self) -> &str {
        self.path().last().unwrap()
    }
}

impl Group {
    /// A serial file may share a resource between tests and hooks.
    /// Reserve the union after all filters and reporter exclusions.
    pub fn locks(&self) -> BTreeSet<&str> {
        self.cases
            .iter()
            .flat_map(|case| case.decl.locks.iter().map(String::as_str))
            .collect()
    }

    pub fn describe(&self, case: &Case) -> Value {
        let row = &case.decl;
        let mut path = vec![self.relative.as_str()];
        path.extend(row.path.iter().map(String::as_str));
        let mut info = json!({"testId":case.key,"title":case.title(),"titlePath":path,
            "project":self.name,"file":row.location["file"],"line":row.location["line"],"column":row.location["column"],
            "tags":row.tags,"locks":row.locks,"annotations":row.annotations,"repeatEachIndex":self.repeat,
            "timeout":case.timeout,"retries":case.retries.max,"skip":case.skip(),"only":row.only});
        if let Some(mark) = &case.mark {
            info["expectedStatus"] = json!(if case.skip().is_some() {
                "skipped"
            } else {
                "failed"
            });
            info["annotations"]
                .as_array_mut()
                .unwrap()
                .push(mark.clone());
        }
        info
    }
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

// Ignore files belong to the test directory hierarchy, which may be
// exported without a Git repository. A child inherits rules in order,
// and a later negation can re-include a file below an excluded directory.
struct IgnoreRule {
    directory: PathBuf,
    matcher: globset::GlobMatcher,
    directory_only: bool,
    basename: bool,
    include: bool,
}

impl IgnoreRule {
    fn append(root: &Path, dir: &Path, rules: &mut Vec<Rc<Self>>) -> Result<()> {
        let Some(file) = source::existing(root, &dir.join(".gitignore"))? else {
            return Ok(());
        };
        let contents = source::read(&file)?;
        for line in contents
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
        {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let include = line.starts_with('!');
            let pattern = line.strip_prefix('!').unwrap_or(line);
            let directory_only = pattern.ends_with('/');
            let pattern = pattern.trim_end_matches('/');
            let basename = !pattern.contains('/');
            let pattern = pattern.trim_start_matches('/');
            if pattern.is_empty() {
                continue;
            }
            let matcher = GlobBuilder::new(pattern)
                .literal_separator(true)
                .backslash_escape(true)
                .build()
                .with_context(|| format!("invalid ignore pattern in {}", file.display()))?
                .compile_matcher();
            rules.push(Rc::new(Self {
                directory: dir.to_owned(),
                matcher,
                directory_only,
                basename,
                include,
            }))
        }
        Ok(())
    }

    fn matches(&self, path: &Path, directory: bool) -> bool {
        if self.directory_only && !directory {
            return false;
        }
        let relative = if self.basename {
            Path::new(path.file_name().unwrap())
        } else {
            path.strip_prefix(&self.directory).unwrap()
        };
        self.matcher.is_match(relative)
    }
}

fn files(root: &Path, outputs: &BTreeSet<PathBuf>, respect_ignore: bool) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![(root.to_owned(), vec![], true)];
    let mut files = vec![];
    while let Some((dir, mut rules, included)) = dirs.pop() {
        if respect_ignore {
            IgnoreRule::append(root, &dir, &mut rules)?;
        }
        let may_restore = rules.iter().any(|rule| rule.include);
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
            let keep = rules
                .iter()
                .rev()
                .find(|rule| rule.matches(&path, ty.is_dir()))
                .map_or(included, |rule| rule.include);
            if ty.is_dir() {
                if (keep || may_restore)
                    && !outputs.contains(&path)
                    && !matches!(
                        item.file_name().to_str(),
                        Some(".git" | ".worktrees" | "node_modules" | "target")
                    )
                {
                    dirs.push((path, rules.clone(), keep))
                }
            } else if keep
                && ty.is_file()
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("js" | "ts" | "cjs" | "mjs" | "cts" | "mts" | "tsx" | "jsx")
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

// A project's compiled expressions are shared by its cases. Only error
// messages from the current attempt can enable a conditional retry.
// The public maximum remains available before any error has occurred.
#[derive(Clone, Default)]
pub(super) struct Retries {
    pub max: usize,
    unconditional: usize,
    conditions: Rc<[(Regex, usize)]>,
}

impl Retries {
    pub fn parse(value: &Value) -> Result<Self> {
        fn count(v: &Value) -> Result<usize> {
            v.as_u64()
                .filter(|n| *n <= 100)
                .map(|v| v as usize)
                .context("expected a retry count from 0 to 100")
        }
        let Some(rules) = value.as_array() else {
            let max = count(value)?;
            return Ok(Self {
                max,
                unconditional: max,
                ..Default::default()
            });
        };
        let mut max = 0;
        let mut unconditional = 0;
        let mut conditions = Vec::new();
        for rule in rules {
            let n = count(&rule["count"])?;
            max = max.max(n);
            if let Some(condition) = rule.get("condition") {
                let pattern = condition["$regex"]
                    .as_str()
                    .context("expected a regular expression in retries.condition")?;
                conditions.push((
                    regex(pattern, condition["flags"].as_str().unwrap_or(""))?,
                    n,
                ));
            } else {
                unconditional = unconditional.max(n);
            }
        }
        Ok(Self {
            max,
            unconditional,
            conditions: conditions.into(),
        })
    }
    pub fn limit(&self, row: &Value) -> usize {
        self.conditions
            .iter()
            .fold(self.unconditional, |limit, (pattern, count)| {
                if *count > limit
                    && row["errors"].as_array().is_some_and(|errors| {
                        errors
                            .iter()
                            .any(|error| pattern.is_match(error["message"].as_str().unwrap_or("")))
                    })
                {
                    *count
                } else {
                    limit
                }
            })
    }
    pub fn conditional(&self) -> bool {
        !self.conditions.is_empty()
    }
}

impl<'de> Deserialize<'de> for Retries {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::parse(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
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

/// External bundles use the same path globs as testMatch. The list
/// applies to the importing file, independently for every module.
#[derive(Default)]
pub(super) struct External(Vec<Pattern>);

impl External {
    pub fn new(build: &Value) -> Result<Self> {
        ensure!(
            build.is_null() || build.is_object(),
            "expected build options"
        );
        let Some(list) = build.get("external") else {
            return Ok(Self::default());
        };
        ensure!(
            list.as_array()
                .is_some_and(|a| a.iter().all(Value::is_string)),
            "expected build.external to be a list of glob patterns"
        );
        Ok(Self(patterns(list, true)?))
    }

    pub fn matches(&self, path: &Path) -> bool {
        !self.0.is_empty() && matches_any(&self.0, &slash(path))
    }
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
    fn parse(text: &str, remote: bool) -> Result<Self> {
        let (name, line, column) = location(text);
        // An MCP location is a pattern against already collected files.
        // Absolute names from test_list are literal. Never probe a path
        // on the host (including a UNC share) supplied by a peer.
        let file = if remote && Path::new(name).is_absolute() {
            regex(
                &format!("^{}$", regex::escape(&slash(Path::new(name)))),
                "i",
            )?
        } else if !remote && Path::new(name).exists() {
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
                .map(|s| Filter::parse(s, options.mcp.is_some()))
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
        let retries = decl.retries.as_ref().unwrap_or(&self.retries).clone();
        Ok(Case {
            selected: false,
            mark: None,
            decl,
            key,
            timeout,
            retries,
        })
    }
}

// Compare a local commit with the combined index and working tree.
// There is no subprocess, network fetch or shell interpretation of the
// revision. Limit Git's walk to this configuration directory, including
// untracked files while keeping ignored build outputs out of the diff.
fn changed(root: &Path, revision: &str) -> Result<BTreeSet<PathBuf>> {
    let (repository, prefix) =
        super::git_info::worktree(root).context("--only-changed requires a Git working tree")?;
    let commit = repository
        .revparse_single(revision)
        .and_then(|object| object.peel_to_commit())
        .with_context(|| {
            format!(
                "cannot resolve local Git revision {revision}. Check the available commit history"
            )
        })?;
    let tree = commit.tree()?;
    let mut options = git2::DiffOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .ignore_submodules(true)
        .skip_binary_check(true)
        .disable_pathspec_match(true);
    if !prefix.as_os_str().is_empty() {
        options.pathspec(&prefix)?;
    }
    let diff = repository.diff_tree_to_workdir_with_index(Some(&tree), Some(&mut options))?;
    let mut files = BTreeSet::new();
    for delta in diff.deltas() {
        if let Some(path) = delta.new_file().path()
            && let Ok(relative) = path.strip_prefix(&prefix)
        {
            files.insert(root.join(relative));
        }
    }
    Ok(files)
}

// Seed discovery and collection must agree on ignore rules and custom
// testMatch patterns, including files outside the usual *.spec.ts form.
pub(super) struct TestFiles {
    include: Vec<Pattern>,
    exclude: Vec<Pattern>,
}
impl TestFiles {
    pub fn new(project: &Project) -> Result<Self> {
        let row = &project.settings;
        let include = if row["testMatch"].is_null() {
            vec![Pattern::Text(Regex::new(
                r"(?i)\.(test|spec)\.(?:[cm]?[jt]s|[jt]sx)$",
            )?)]
        } else {
            patterns(&row["testMatch"], true)?
        };
        Ok(Self {
            include,
            exclude: patterns(&row["testIgnore"], true)?,
        })
    }
    pub fn accepts(&self, path: &Path) -> bool {
        let name = slash(path);
        matches_any(&self.include, &name) && !matches_any(&self.exclude, &name)
    }
}

pub(super) fn project_files(options: &Options, project: &Project) -> Result<Vec<PathBuf>> {
    // A configured project may be waiting for its first test. Empty
    // siblings must not prevent collection of another project.
    if !project.directory.try_exists()? {
        return Ok(vec![]);
    }
    let rules = TestFiles::new(project)?;
    let row = &project.settings;
    // Projects can share a test tree. Do not discover an earlier
    // run's generated scripts as test cases of a sibling project.
    let outputs = options
        .projects
        .iter()
        .map(|p| options.root.join(&p.output))
        .chain([options.root.join(&options.output)])
        .collect();
    let mut paths = files(
        &project.directory,
        &outputs,
        row["respectGitIgnore"] == true,
    )?;
    paths.retain(|path| rules.accepts(path));
    Ok(paths)
}

pub(super) async fn plan(
    args: &Args,
    options: &Options,
    reporters: &mut super::reporter::Reporters,
) -> Result<Vec<Group>> {
    let changes = args
        .only_changed
        .as_deref()
        .map(|rev| changed(&options.root, rev))
        .transpose()?;
    let filters = Filters::new(args, options)?;
    let tags: Vec<String> = serde_json::from_value(options.config["tags"].clone())?;
    let mut plan = vec![];
    let mut cache = BTreeMap::<PathBuf, (Rc<source::Program>, Vec<Rc<Declaration>>)>::new();
    let required: BTreeSet<_> = options
        .projects
        .iter()
        .filter(|p| p.included && !p.teardown)
        .flat_map(|p| p.dependencies.iter().copied())
        .collect();
    let mut only = false;
    let mut total = 0;
    for (index, project) in options
        .projects
        .iter()
        .enumerate()
        .filter(|(_, p)| p.included)
    {
        let row = &project.settings;
        let grep = patterns(&row["grep"], false)?;
        let invert = patterns(&row["grepInvert"], false)?;
        let full = project.teardown || required.contains(&index);
        let selected = project.selected && !project.teardown;
        for path in project_files(options, project)? {
            let name = slash(&path);
            if !full
                && !filters.files.is_empty()
                && !filters.files.iter().any(|f| f.file.is_match(&name))
            {
                continue;
            }
            let relative = slash(path.strip_prefix(&project.directory)?);
            if !cache.contains_key(&path) {
                let code = options.module(&path)?;
                let value = collect(&code, false, json!(options.environment))
                    .await
                    .with_context(|| format!("collecting {relative}"))?;
                let mut declarations: Vec<Declaration> = serde_json::from_value(value)?;
                // Add run tags before filtering and before caching this
                // file for multiple projects and repetitions.
                for (n, d) in declarations.iter_mut().enumerate() {
                    d.tags.splice(..0, tags.iter().cloned());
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
            // Apply file impact before .only. A focused test in an
            // unrelated file must not suppress a changed test.
            let selected = selected && changes.as_ref().is_none_or(|files| code.affected(files));
            if !selected && !full {
                continue;
            }
            let mut enabled = vec![];
            for decl in decls {
                if decl.only {
                    ensure!(!options.forbid_only, ".only is forbidden in {relative}");
                }
                let title = format!(
                    "{} {} {} {}",
                    project.name,
                    relative,
                    decl.path.join(" "),
                    decl.tags.join(" ")
                );
                if (!grep.is_empty() && !matches_any(&grep, &title)) || matches_any(&invert, &title)
                {
                    continue;
                }
                let picked = selected && filters.accepts(&project.name, &name, decl, &title);
                only |= picked && decl.only;
                if full || picked {
                    enabled.push((decl, picked))
                }
            }
            for repeat in 0..project.repeat {
                let mut previous = None;
                for &(decl, picked) in &enabled {
                    let mut case = project.case(decl.clone(), &relative, repeat)?;
                    case.selected = picked
                        && filters
                            .failed
                            .as_ref()
                            .is_none_or(|set| set.contains(&case.key));
                    if !full && !case.selected {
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
    // Determine top-level work first. A project needed by any selected
    // consumer supplies all its setup cases, independent of file filters.
    // A sibling whose only consumer was filtered out remains dormant.
    let selected = |case: &Case| case.selected && (!only || case.decl.only);
    let dependencies = |roots: Vec<usize>| {
        let mut result = BTreeSet::new();
        let mut pending = roots;
        while let Some(project) = pending.pop() {
            for &dep in &options.projects[project].dependencies {
                if result.insert(dep) {
                    pending.push(dep)
                }
            }
        }
        result
    };
    let setup = dependencies(
        plan.iter()
            .filter(|g| g.cases.iter().any(selected))
            .map(|g| g.project)
            .collect(),
    );
    let primary = |project: usize| !options.projects[project].teardown && !setup.contains(&project);
    for g in &mut plan {
        if primary(g.project) {
            g.cases.retain(selected)
        }
    }
    plan.retain(|g| !g.cases.is_empty());
    let unsharded = reporters.preprocess(options, &mut plan, primary).await?;
    if let Some(seed) = options.seed {
        plan.sort_by_cached_key(|g| {
            (
                g.project,
                Sha256::digest(format!("{seed}:{}", g.cases[0].key)),
            )
        })
    }
    if !unsharded && let Some((i, n)) = options.shard {
        let mut cursor = 0;
        let total = plan
            .iter()
            .filter(|g| primary(g.project))
            .map(|g| g.cases.len())
            .sum::<usize>();
        let boundary = |k: usize| total / n * k + k.min(total % n);
        let range = boundary(i - 1)..boundary(i);
        plan.retain(|g| {
            if !primary(g.project) {
                return true;
            }
            let start = cursor;
            cursor += g.cases.len();
            range.contains(&start)
        });
    }
    // Interactive selection is a subset of this precise shard. Include
    // every dependency of a selected case, even if it was not visible
    // under the viewer's text filter. Reject stale selections.
    let ui = options.ui.as_ref().and_then(|ui| ui.selected());
    let selected = if let Some(server) = &options.mcp {
        server.select(&mut plan)?
    } else {
        None
    };
    let editor = options.server.as_ref().and_then(|s| s.selected.as_ref());
    if let Some(ids) = selected.as_ref().or(ui.as_deref()).or(editor) {
        let mut found = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for group in &plan {
            for case in &group.cases {
                if ids.contains(&case.key) {
                    found.insert(&case.key);
                    roots.insert(group.project);
                }
            }
        }
        ensure!(
            found.len() == ids.len(),
            "some selected tests changed, refresh the test list"
        );
        let required = dependencies(roots.iter().copied().collect());
        for group in &mut plan {
            let project = &options.projects[group.project];
            let cleanup = project.teardown
                && project
                    .dependencies
                    .iter()
                    .any(|p| required.contains(p) || roots.contains(p));
            if !cleanup && !required.contains(&group.project) {
                group.cases.retain(|case| ids.contains(&case.key))
            }
        }
        plan.retain(|g| !g.cases.is_empty());
        return Ok(plan);
    }
    // A shard only needs setup and cleanup for its own consumers.
    let roots: Vec<_> = plan
        .iter()
        .filter(|g| primary(g.project))
        .map(|g| g.project)
        .collect();
    let mut active = dependencies(roots.clone());
    active.extend(roots);
    plan.retain(|g| {
        let project = &options.projects[g.project];
        if project.teardown {
            project
                .dependencies
                .iter()
                .any(|consumer| active.contains(consumer))
        } else {
            active.contains(&g.project)
        }
    });
    Ok(plan)
}

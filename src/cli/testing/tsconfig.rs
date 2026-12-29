//! Resolve local TypeScript path mappings without running a package
//! manager. Configuration inheritance and every mapped target stay under
//! the same checked root as an ordinary relative test import.
use super::{discover::External, source};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    base_url: Option<String>,
    paths: Option<BTreeMap<String, Vec<String>>>,
    allow_js: Option<bool>,
    #[serde(flatten)]
    emit: Emit,
}

/// Transformation settings inherit independently. A child target can
/// change the default without cancelling an explicit class field mode.
#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Emit {
    target: Option<String>,
    use_define_for_class_fields: Option<bool>,
    jsx: Option<String>,
    jsx_factory: Option<String>,
    jsx_fragment_factory: Option<String>,
    jsx_import_source: Option<String>,
}

impl Emit {
    fn inherit(&mut self, other: &Self) {
        self.use_define_for_class_fields = other
            .use_define_for_class_fields
            .or(self.use_define_for_class_fields);
        for (field, value) in [
            (&mut self.target, &other.target),
            (&mut self.jsx, &other.jsx),
            (&mut self.jsx_factory, &other.jsx_factory),
            (&mut self.jsx_fragment_factory, &other.jsx_fragment_factory),
            (&mut self.jsx_import_source, &other.jsx_import_source),
        ] {
            if value.is_some() {
                field.clone_from(value);
            }
        }
    }

    pub fn options(self) -> oxc_transformer::TransformOptions {
        let mut options = oxc_transformer::TransformOptions::default();
        let define = self.use_define_for_class_fields.unwrap_or_else(|| {
            self.target.is_none_or(|target| {
                let target = target.to_ascii_lowercase();
                target == "esnext"
                    || target
                        .strip_prefix("es")
                        .and_then(|year| year.parse::<u32>().ok())
                        .is_some_and(|year| year >= 2022)
            })
        });
        if !define {
            // Lower only the field semantics. Targeting the whole output
            // at ES5 would replace native async functions and their stacks.
            options.assumptions.set_public_class_fields = true;
            options.typescript.remove_class_fields_without_initializer = true;
            options.env.es2022.class_properties = Some(Default::default());
        }
        match self.jsx.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("react-jsx" | "react-jsxdev") => {
                options.jsx.import_source = self.jsx_import_source;
                options.jsx.development = self
                    .jsx
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("react-jsxdev"));
            }
            _ => {
                // Classic JSX can use a project-local factory with no
                // ambient React package or package manager.
                options.jsx.runtime = oxc_transformer::JsxRuntime::Classic;
                if let Some(name) = self.jsx_factory {
                    options.typescript.jsx_pragma = name.clone().into();
                    options.jsx.pragma = Some(name);
                }
                if let Some(name) = self.jsx_fragment_factory {
                    options.typescript.jsx_pragma_frag = name.clone().into();
                    options.jsx.pragma_frag = Some(name);
                }
            }
        }
        options
    }
}

#[derive(Deserialize)]
struct Reference {
    path: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    extends: Value,
    references: Vec<Reference>,
    compiler_options: Options,
}

struct Mappings {
    dir: PathBuf,
    entries: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Default)]
struct Rules {
    base: Option<PathBuf>,
    allow_js: Option<bool>,
    paths: Option<Rc<Mappings>>,
    emit: Emit,
}

impl Rules {
    fn inherit(&mut self, other: &Self) {
        self.emit.inherit(&other.emit);
        if other.paths.is_some() {
            self.paths.clone_from(&other.paths)
        }
        if other.base.is_some() {
            self.base.clone_from(&other.base)
        }
        if other.allow_js.is_some() {
            self.allow_js = other.allow_js
        }
    }

    fn mapped(&self, root: &Path, name: &str, js: bool) -> Result<Option<PathBuf>> {
        if js && self.allow_js != Some(true) {
            return Ok(None);
        }
        if let Some(paths) = &self.paths {
            // Exact aliases precede patterns. Among wildcard patterns
            // the longest literal prefix wins, then the ordered targets.
            let dir = self.base.as_deref().unwrap_or(&paths.dir);
            for (key, targets) in &paths.entries {
                let middle = if let Some((start, end)) = key.split_once('*') {
                    let Some(part) = name.strip_prefix(start).and_then(|s| s.strip_suffix(end))
                    else {
                        continue;
                    };
                    part
                } else if key == name {
                    name
                } else {
                    continue;
                };
                for target in targets {
                    if let Some(path) = source::find(root, dir, &target.replacen('*', middle, 1))? {
                        return Ok(Some(path));
                    }
                }
            }
        }
        // A configured baseUrl is also the final implicit '*' mapping.
        match &self.base {
            Some(base) => source::find(root, base, name),
            None => Ok(None),
        }
    }
}

// A project reference contributes another set of mappings. An extended
// configuration instead contributes defaults to the importing project.
struct Project {
    rules: Rules,
    references: Vec<PathBuf>,
}

pub(super) struct Resolver<'a> {
    pub(super) root: &'a Path,
    fixed: Option<&'a Path>,
    pub external: &'a External,
    projects: BTreeMap<PathBuf, Project>,
}

/// Resolve an explicit override before collecting any tests. Reuse the
/// source path policy even for inherited configuration files.
pub(super) fn explicit(root: &Path, path: &Path) -> Result<PathBuf> {
    let relative = if path.is_absolute() {
        // On Windows the canonical workspace root may use a verbatim
        // prefix even when the CLI path did not include it.
        let mut parent = path;
        let mut parts = Vec::new();
        while parent.canonicalize().ok().as_deref() != Some(root) {
            parts.push(parent.file_name().context("tsconfig outside workspace")?);
            parent = parent.parent().context("tsconfig outside workspace")?;
        }
        parts.into_iter().rev().collect::<PathBuf>()
    } else {
        path.to_owned()
    };
    let name = relative
        .to_str()
        .context("invalid tsconfig path")?
        .replace('\\', "/");
    config_path(root, root, &name)
}

fn config_path(root: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    let path = source::local(root, dir, name)?;
    if matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("json" | "jsonc")
    ) {
        if let Some(existing) = source::existing(root, &path)? {
            return Ok(existing);
        }
    } else {
        if path != root
            && let Some(file) = source::existing(root, &path.with_added_extension("json"))?
        {
            return Ok(file);
        }
        if let Some(file) = source::existing(root, &path.join("tsconfig.json"))? {
            return Ok(file);
        }
    }
    bail!("cannot resolve tsconfig {name}")
}

impl<'a> Resolver<'a> {
    pub fn new(root: &'a Path, fixed: Option<&'a Path>, external: &'a External) -> Result<Self> {
        let mut resolver = Self {
            root,
            fixed,
            external,
            projects: BTreeMap::new(),
        };
        if let Some(file) = fixed {
            resolver.load(file, &mut BTreeSet::new())?;
        }
        Ok(resolver)
    }

    fn load(&mut self, file: &Path, stack: &mut BTreeSet<PathBuf>) -> Result<()> {
        if self.projects.contains_key(file) {
            return Ok(());
        }
        ensure!(
            stack.len() < 24 && self.projects.len() + stack.len() < 128,
            "too many tsconfig files"
        );
        ensure!(
            stack.insert(file.to_owned()),
            "circular tsconfig inheritance at {}",
            file.display()
        );
        let dir = file.parent().context("missing tsconfig directory")?;
        let text = source::read(file)?;
        let mut data = text.trim_start_matches('\u{feff}').as_bytes().to_vec();
        crate::config::strip_jsonc(&mut data)?;
        let config: Config =
            serde_json::from_slice(&data).with_context(|| format!("reading {}", file.display()))?;
        let mut rules = Rules::default();
        let bases = match &config.extends {
            Value::Null => &[][..],
            Value::Array(list) => list.as_slice(),
            item => std::slice::from_ref(item),
        };
        let mut references = BTreeSet::new();
        for base in bases {
            let name = base.as_str().context("expected a tsconfig extends path")?;
            let path = config_path(self.root, dir, name)?;
            self.load(&path, stack)?;
            let parent = &self.projects[&path];
            rules.inherit(&parent.rules);
            references.extend(parent.references.iter().cloned());
        }
        let settings = config.compiler_options;
        rules.emit.inherit(&settings.emit);
        if let Some(base) = settings.base_url {
            rules.base = Some(source::local(self.root, dir, &base)?);
        }
        if let Some(paths) = settings.paths {
            let mut entries = Vec::new();
            for (key, values) in paths {
                ensure!(
                    key.matches('*').count() <= 1
                        && !values.is_empty()
                        && values
                            .iter()
                            .all(|s| !s.is_empty() && s.matches('*').count() <= 1),
                    "invalid tsconfig path mapping {key}"
                );
                entries.push((key, values))
            }
            entries.sort_by_key(|(k, _)| std::cmp::Reverse(k.find('*').unwrap_or(usize::MAX)));
            rules.paths = Some(Rc::new(Mappings {
                dir: dir.to_owned(),
                entries,
            }));
        }
        rules.allow_js = settings
            .allow_js
            .or(rules.allow_js)
            .or_else(|| file.ends_with("jsconfig.json").then_some(true));
        let mut ordered = Vec::new();
        for item in config.references {
            let path = config_path(self.root, dir, &item.path)?;
            self.load(&path, stack)?;
            if !ordered.contains(&path) {
                ordered.push(path)
            }
        }
        ordered.extend(references);
        self.projects.insert(
            file.to_owned(),
            Project {
                rules,
                references: ordered,
            },
        );
        stack.remove(file);
        Ok(())
    }

    fn nearest(&self, mut dir: &Path) -> Result<Option<PathBuf>> {
        if let Some(file) = self.fixed {
            return Ok(Some(file.to_owned()));
        }
        loop {
            for name in ["tsconfig.json", "jsconfig.json"] {
                if let Some(file) = source::existing(self.root, &dir.join(name))? {
                    return Ok(Some(file));
                }
            }
            if dir == self.root {
                return Ok(None);
            }
            dir = dir.parent().context("module outside workspace")?;
        }
    }

    pub fn emit(&mut self, file: &Path) -> Result<Emit> {
        let dir = file.parent().context("missing module directory")?;
        let Some(config) = self.nearest(dir)? else {
            return Ok(Emit::default());
        };
        self.load(&config, &mut BTreeSet::new())?;
        Ok(self.projects[&config].rules.emit.clone())
    }

    pub fn resolve(&mut self, file: &Path, name: &str) -> Result<PathBuf> {
        let dir = file.parent().context("missing module directory")?;
        if self.external.matches(file) {
            return source::exact(self.root, dir, name);
        }
        if name.starts_with("./") || name.starts_with("../") {
            return source::resolve(self.root, dir, name);
        }
        if !name.contains([':', '\\', '\0'])
            && !name.starts_with('/')
            && let Some(path) = self.nearest(dir)?
        {
            self.load(&path, &mut BTreeSet::new())?;
            let js = matches!(
                file.extension().and_then(|s| s.to_str()),
                Some("js" | "jsx" | "cjs" | "mjs")
            );
            let mut seen = BTreeSet::new();
            let mut pending = vec![&path];
            while let Some(file) = pending.pop() {
                if !seen.insert(file) {
                    continue;
                }
                let project = &self.projects[file];
                if let Some(target) = project.rules.mapped(self.root, name, js)? {
                    return Ok(target);
                }
                pending.extend(project.references.iter().rev());
            }
        }
        bail!("unsupported test module {name}. Use a project file or the built-in browser API")
    }
}

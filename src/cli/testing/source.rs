//! Link test modules before entering the interpreter. Only the embedded
//! APIs and project files under the configuration root exist.
//! Neither a package manager nor a host module loader runs user code.
use super::{discover::External, inline::Literal, tsconfig::Resolver};
use crate::{
    agent::files,
    script::{SOURCE_BYTES, Script, Source},
};
use anyhow::{Context, Result, bail, ensure};
use oxc_allocator::Allocator;
use oxc_ast::{
    AstKind,
    ast::{
        BindingPattern, Declaration, ExportDefaultDeclarationKind as DefaultExport, Expression,
        ImportDeclarationSpecifier as Specifier, Statement, WithClause,
    },
};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) fn read(path: &Path) -> Result<String> {
    let mut content = String::new();
    files::regular(path)?
        .take(SOURCE_BYTES as u64 + 1)
        .read_to_string(&mut content)?;
    ensure!(content.len() <= SOURCE_BYTES, "test source exceeds 128 KiB");
    Ok(content)
}

const EXTENSIONS: [&str; 7] = ["ts", "js", "mts", "mjs", "cts", "cjs", "json"];
const API: [&str; 12] = [
    "test",
    "mergeTests",
    "mergeExpects",
    "defineConfig",
    "expect",
    "devices",
    "chromium",
    "firefox",
    "webkit",
    "request",
    "selectors",
    "errors",
];

/// Resolve '..' lexically from the importing file. Check the entire
/// resulting path, including parent links and Windows junctions, before
/// probing a candidate. A .js specifier can name a TypeScript source.
pub(super) fn local(root: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !name.contains([':', '\\', '\0']) && !name.starts_with('/'),
        "invalid test module {name}"
    );
    let mut path = dir.to_owned();
    for part in name.split('/') {
        match part {
            "" | "." => continue,
            ".." => ensure!(path != root && path.pop(), "test module outside workspace"),
            _ => {
                ensure!(
                    !part.ends_with([' ', '.'])
                        && ![".git", ".worktrees", "node_modules", "target"]
                            .iter()
                            .any(|reserved| part.eq_ignore_ascii_case(reserved)),
                    "invalid test module {name}"
                );
                path.push(part);
            }
        }
    }
    Ok(path)
}

/// No TypeScript aliases or implicit .js-to-.ts replacement inside an
/// already built module. The ordinary workspace checks still apply.
pub(super) fn exact(root: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        name.starts_with("./") || name.starts_with("../"),
        "unsupported external module {name}"
    );
    let path = local(root, dir, name)?;
    ensure!(
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| EXTENSIONS.contains(&s)),
        "expected a file extension on external module {name}"
    );
    existing(root, &path)?.with_context(|| format!("cannot resolve external module {name}"))
}

pub(super) fn resolve(root: &Path, dir: &Path, name: &str) -> Result<PathBuf> {
    find(root, dir, name)?.with_context(|| format!("cannot resolve test module {name}"))
}

// A missing candidate lets the next alias or file extension match.
// Invalid paths and access errors must never be treated as a miss.
pub(super) fn find(root: &Path, dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    let path = local(root, dir, name)?;
    let mut candidates = vec![];
    if let Some(ext) = path
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| EXTENSIONS.contains(s))
    {
        candidates.push(path.clone());
        if let Some(ts) = match ext {
            "js" => Some("ts"),
            "mjs" => Some("mts"),
            "cjs" => Some("cts"),
            _ => None,
        } {
            candidates.push(path.with_extension(ts));
        }
    } else {
        // Append rather than replace the last suffix of e.g. ./page.model.
        if path != root {
            candidates.extend(EXTENSIONS.map(|ext| path.with_added_extension(ext)));
        }
        candidates.extend(EXTENSIONS.map(|ext| path.join("index").with_extension(ext)));
    }
    for candidate in candidates {
        if let Some(file) = existing(root, &candidate)? {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

pub(super) fn existing(root: &Path, candidate: &Path) -> Result<Option<PathBuf>> {
    let mut full = root.to_owned();
    for part in candidate.strip_prefix(root)? {
        full.push(part);
        let meta = match full.symlink_metadata() {
            Ok(meta) => meta,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(!meta.is_symlink(), "links are not allowed in test modules");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    == 0,
                "reparse points are not allowed in test modules"
            );
        }
    }
    if full.is_file() {
        let target = full.canonicalize()?;
        ensure!(target.starts_with(root), "test module outside workspace");
        return Ok(Some(target));
    }
    Ok(None)
}

/// Keep the exact source graph collected for each worker. Test selection
/// and execution must not observe two different copies of a fixture.
pub(super) struct Program {
    code: String,
    pub(super) sources: Arc<[Source]>,
    literals: Vec<Vec<Literal>>,
}

impl Program {
    // This is the linked graph including the entry point and indirect
    // imports. Match real paths so aliases cannot hide fixture changes.
    pub fn affected(&self, files: &BTreeSet<PathBuf>) -> bool {
        self.sources
            .iter()
            .any(|source| files.contains(Path::new(&source.file)))
    }

    pub fn inline_site(&self, p: &Value) -> Result<(&Source, &[Literal])> {
        let file = p["_site"]["file"]
            .as_str()
            .context("missing inline snapshot site")?;
        let index = self
            .sources
            .iter()
            .position(|s| s.file == file)
            .context("unknown inline snapshot module")?;
        Ok((&self.sources[index], &self.literals[index]))
    }

    // A caught exception carries a textual VM stack. Map only recognized
    // program frames, leaving library and browser-side stacks intact.
    // Rendered stack text is never used to authorize a file read.
    pub fn map_error(&self, error: &mut Value) {
        let Some(stack) = error.get("stack").and_then(Value::as_str) else {
            return;
        };
        static FRAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"<program>:(\d{1,9}):(\d{1,9})").unwrap()
        });
        let mut output = String::new();
        let mut pos = 0;
        for frame in FRAME.captures_iter(stack) {
            let (Ok(line), Ok(column)) = (frame[1].parse(), frame[2].parse()) else {
                continue;
            };
            let (file, line, column) = Source::locate(&self.sources, line, column);
            if line == 0 || line as usize > file.text.lines().count() {
                continue;
            }
            let span = frame.get(0).unwrap();
            output.push_str(&stack[pos..span.start()]);
            let _ = write!(output, "{}:{line}:{column}", file.file);
            pos = span.end();
            if output.len() >= 8192 {
                break;
            }
        }
        if pos > 0 {
            output.push_str(&stack[pos..]);
            output.truncate(output.floor_char_boundary(8192));
            error["stack"] = Value::String(output);
        }
    }

    pub fn reporter(mut self, args: Value) -> Result<Script> {
        // Keep the prefix on the same line to preserve module locations.
        self.code
            .insert_str(0, "const console=__chReportConsole();");
        self.code.push_str(include_str!("reporter.js"));
        Script::reporter(self.code, args, self.sources)
    }

    pub fn script(&self, args: Value, tail: &str) -> Result<Script> {
        let mut code = self.code.clone();
        code.push_str(tail);
        Script::test_program(code, args, self.sources.clone())
    }
}

#[derive(Clone, Copy)]
enum Import {
    Builtin(bool),
    File(usize),
}

impl Import {
    /// Every possible target belongs to the checked source graph.
    /// A dynamic import discovers the file now but evaluates it only
    /// when execution reaches the expression in its own interpreter.
    fn resolve(
        resolver: &mut Resolver<'_>,
        file: &Path,
        paths: &mut Vec<PathBuf>,
        name: &str,
        json: bool,
    ) -> Result<Self> {
        match name {
            "@playwright/test" | "playwright/test" | "cyberhand/test" | "playwright" => {
                ensure!(!json, "expected JSON module {name}");
                Ok(Import::Builtin(name == "playwright"))
            }
            _ => {
                let path = resolver.resolve(file, name)?;
                ensure!(
                    !json || path.extension().is_some_and(|s| s == "json"),
                    "expected JSON module {name}"
                );
                let index = paths.iter().position(|p| p == &path).unwrap_or_else(|| {
                    paths.push(path);
                    paths.len() - 1
                });
                ensure!(paths.len() <= 128, "too many test modules");
                Ok(Import::File(index))
            }
        }
    }

    fn namespace(self) -> String {
        match self {
            Self::Builtin(_) => "__chTestAPI".into(),
            Self::File(i) => format!("__chModule{i}"),
        }
    }

    fn get(self, field: &str, unit: &mut Unit) -> Result<String> {
        match self {
            Self::Builtin(browser) => {
                if field == "default" {
                    return Ok(if browser {
                        "__chTestAPI"
                    } else {
                        "__chTestAPI.test"
                    }
                    .into());
                }
                ensure!(API.contains(&field), "unknown test import {field}");
                Ok(format!("__chTestAPI.{field}"))
            }
            Self::File(i) => {
                unit.required.push((i, field.to_owned()));
                Ok(format!("__chModule{i}[{}]", serde_json::to_string(field)?))
            }
        }
    }
}

#[derive(Default)]
struct Unit {
    literals: Vec<Literal>,
    imports: Vec<usize>,
    required: Vec<(usize, String)>,
    exports: BTreeMap<String, String>,
    stars: Vec<usize>,
    body: String,
}

impl Unit {
    fn import(
        &mut self,
        resolver: &mut Resolver<'_>,
        file: &Path,
        paths: &mut Vec<PathBuf>,
        name: Option<&str>,
        attributes: Option<&WithClause<'_>>,
    ) -> Result<Import> {
        let name = name.context("invalid module name")?;
        let json = attributes.filter(|clause| !clause.with_entries.is_empty());
        if let Some(clause) = json {
            ensure!(
                clause.with_entries.len() == 1
                    && clause.with_entries[0].key.as_js_str().as_str() == Some("type")
                    && clause.with_entries[0].value.value.as_str() == Some("json"),
                "unsupported import attributes for {name}"
            );
        }
        let module = Import::resolve(resolver, file, paths, name, json.is_some())?;
        if let Import::File(index) = module
            && !self.imports.contains(&index)
        {
            self.imports.push(index)
        }
        Ok(module)
    }

    fn export(&mut self, name: &str, expression: String) -> Result<()> {
        ensure!(
            self.exports.insert(name.to_owned(), expression).is_none(),
            "duplicate test export {name}"
        );
        Ok(())
    }
}

// Keep one mapping per edit boundary. The interpreter counts UTF-16
// columns, including the prefix of a call on the same line as an import.
fn rewrite(source: &mut Source, mut edits: Vec<(Span, String)>) -> Result<String> {
    edits.sort_unstable_by_key(|(span, _)| span.start);
    let mut body = String::new();
    let mut pos = 0;
    let (mut line, mut from, mut to) = (1, 1, 1);
    for (span, replacement) in edits {
        let before = &source.text[pos..span.start as usize];
        body.push_str(before);
        if let Some((_, last)) = before.rsplit_once('\n') {
            line += before.matches('\n').count() as u32;
            from = last.encode_utf16().count() as u32 + 1;
            to = from;
        } else {
            let len = before.encode_utf16().count() as u32;
            from += len;
            to += len;
        }
        let old = span.source_text(&source.text);
        if let Some((_, last)) = old.rsplit_once('\n') {
            let count = old.matches('\n').count();
            body.extend(std::iter::repeat_n('\n', count));
            line += count as u32;
            from = 1;
            to = last.encode_utf16().count() as u32 + 1;
        } else {
            to += old.encode_utf16().count() as u32;
        }
        body.push_str(&replacement);
        ensure!(body.len() <= SOURCE_BYTES, "linked test exceeds 128 KiB");
        from += replacement.encode_utf16().count() as u32;
        source.columns.push((line, from, to));
        pos = span.end as usize;
    }
    body.push_str(&source.text[pos..]);
    Ok(body)
}

// Import options can contain expressions. Remove only literal JSON
// attributes whose entire meaning is handled by the linker.
fn json_attributes(options: &Expression<'_>) -> bool {
    let Expression::ObjectExpression(outer) = options.get_inner_expression() else {
        return false;
    };
    let Some(attribute) = outer
        .find_property("with")
        .or_else(|| outer.find_property("assert"))
    else {
        return false;
    };
    let Expression::ObjectExpression(inner) = &attribute.value else {
        return false;
    };
    outer.properties.len()==1 && !attribute.computed && inner.properties.len()==1 &&
        inner.find_property("type").is_some_and(|prop| !prop.computed &&
        matches!(&prop.value,Expression::StringLiteral(s) if s.value.as_str()==Some("json")))
}

fn parse(
    resolver: &mut Resolver<'_>,
    path: &Path,
    paths: &mut Vec<PathBuf>,
    source: &mut Source,
) -> Result<Unit> {
    if path.extension().is_some_and(|s| s == "json") {
        // Never splice JSON as an expression. Besides source injection,
        // a JS literal would treat "__proto__" differently from JSON.
        // Keep the original file in the graph for watches and Git selection.
        let text = source.text.strip_prefix('\u{feff}').unwrap_or(&source.text);
        serde_json::from_str::<Value>(text).context("invalid JSON module")?;
        let quoted = serde_json::to_string(text)?
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        return Ok(Unit {
            exports: BTreeMap::from([("default".into(), "__chData".into())]),
            body: format!("const __chData=JSON.parse({quoted});"),
            ..Unit::default()
        });
    }
    let arena = Allocator::default();
    // External modules still need lexical import binding and dependency
    // tracking. Parse them as plain ECMAScript even in a TypeScript graph.
    let external = resolver.external.matches(path);
    let kind = if external {
        SourceType::mjs()
    } else {
        SourceType::from_path(path)?.with_module(true)
    };
    let parsed = Parser::new(&arena, &source.text, kind).parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        if external {
            bail!("build.external requires plain JavaScript: {error}")
        }
        bail!("{error}")
    }
    let result = SemanticBuilder::new()
        .with_build_nodes(true)
        .with_check_syntax_error(true)
        .build(&parsed.program);
    if let Some(error) = result.diagnostics.errors().next() {
        bail!("{error}")
    }
    let semantic = result.semantic;

    let mut unit = Unit {
        literals: semantic
            .nodes()
            .iter()
            .filter_map(|node| Literal::from_node(node.kind()))
            .collect(),
        ..Unit::default()
    };
    let mut edits = vec![];
    let mut aliases = BTreeMap::new();
    let mut locals = vec![];
    let mut added = 0;
    for stmt in &parsed.program.body {
        let mut span = stmt.span();
        let mut replacement = String::new();
        match stmt {
            Statement::ImportDeclaration(item) if !item.import_kind.is_type() => {
                let module = unit.import(
                    resolver,
                    path,
                    paths,
                    item.source.value.as_str(),
                    item.with_clause.as_deref(),
                )?;
                for spec in item.specifiers.iter().flatten() {
                    let expr = match spec {
                        Specifier::ImportSpecifier(s) if s.import_kind.is_type() => continue,
                        Specifier::ImportSpecifier(s) => {
                            module.get(s.imported.name().as_str(), &mut unit)?
                        }
                        Specifier::ImportDefaultSpecifier(_) => module.get("default", &mut unit)?,
                        Specifier::ImportNamespaceSpecifier(_) => module.namespace(),
                    };
                    let local = spec.local().name.as_str();
                    aliases.insert(local, expr.clone());
                    // Follow the imported binding through closures, never
                    // through a shadowing parameter. Detach the receiver
                    // for calls to imported functions. Re-exports use the
                    // same getter, so mutations stay visible across files.
                    for reference in semantic.symbol_references(spec.symbol_id()) {
                        let parent = semantic.nodes().parent_kind(reference.node_id());
                        if !reference.is_value() || matches!(parent, AstKind::ExportSpecifier(_)) {
                            continue;
                        }
                        ensure!(!reference.is_write(), "cannot assign to import {local}");
                        let key = if matches!(parent,AstKind::ObjectProperty(p) if p.shorthand) {
                            format!("{local}:")
                        } else {
                            String::new()
                        };
                        let span = semantic.reference_span(reference);
                        // A replacement beginning with '(' can silently
                        // join two statements separated by a newline.
                        let value = if matches!(parent, AstKind::CallExpression(call) if call.callee.span()==span)
                        {
                            format!("__chImport({expr})")
                        } else {
                            format!("{key}{expr}")
                        };
                        added += value.len();
                        ensure!(added <= SOURCE_BYTES, "linked test exceeds 128 KiB");
                        edits.push((span, value));
                    }
                }
            }
            Statement::ExportDeclaration(item) => {
                let decl = &item.declaration;
                span.end = decl.span().start;
                if !item.export_kind().is_type() {
                    if let Declaration::VariableDeclaration(vars) = decl {
                        for var in &vars.declarations {
                            for id in var.id.get_binding_identifiers() {
                                unit.export(id.name.as_str(), id.name.to_string())?;
                            }
                        }
                    } else if let Some(id) = decl.id() {
                        unit.export(id.name.as_str(), id.name.to_string())?;
                    }
                }
            }
            Statement::ExportDefaultDeclaration(item) => {
                let decl = &item.declaration;
                span.end = decl.span().start;
                let id = match decl {
                    DefaultExport::FunctionDeclaration(f) => f.id.as_ref(),
                    DefaultExport::ClassDeclaration(c) => c.id.as_ref(),
                    DefaultExport::TSInterfaceDeclaration(_) => {
                        edits.push((span, replacement));
                        continue;
                    }
                    _ => None,
                };
                if let Some(id) = id {
                    unit.export("default", id.name.to_string())?;
                } else {
                    if matches!(
                        decl,
                        DefaultExport::FunctionDeclaration(_) | DefaultExport::ClassDeclaration(_)
                    ) {
                        edits.push((Span::new(decl.span().end, decl.span().end), ";".to_owned()));
                    }
                    replacement.push_str("const __chDefault=");
                    unit.export("default", "__chDefault".into())?;
                }
            }
            Statement::ExportNamedDeclaration(item) if !item.export_kind.is_type() => {
                for spec in &item.specifiers {
                    if !spec.export_kind.is_type() {
                        locals.push((spec.local.name(), spec.exported.name()));
                    }
                }
            }
            Statement::ExportFromDeclaration(item) if !item.export_kind.is_type() => {
                let module = unit.import(
                    resolver,
                    path,
                    paths,
                    item.source.value.as_str(),
                    item.with_clause.as_deref(),
                )?;
                for spec in &item.specifiers {
                    if !spec.export_kind.is_type() {
                        let expr = module.get(spec.local.name().as_str(), &mut unit)?;
                        unit.export(spec.exported.name().as_str(), expr)?;
                    }
                }
            }
            Statement::ExportAllDeclaration(item) if !item.export_kind.is_type() => {
                let module = unit.import(
                    resolver,
                    path,
                    paths,
                    item.source.value.as_str(),
                    item.with_clause.as_deref(),
                )?;
                if let Some(name) = &item.exported {
                    unit.export(name.name().as_str(), module.namespace())?;
                } else if let Import::File(i) = module {
                    unit.stars.push(i);
                } else {
                    for field in API {
                        let expr = module.get(field, &mut unit)?;
                        unit.export(field, expr)?;
                    }
                }
            }
            Statement::ImportDeclaration(_)
            | Statement::ExportNamedDeclaration(_)
            | Statement::ExportFromDeclaration(_)
            | Statement::ExportAllDeclaration(_) => {}
            _ => continue,
        }
        edits.push((span, replacement));
    }
    for (local, exported) in locals {
        let expression = aliases
            .get(local.as_str())
            .cloned()
            .unwrap_or_else(|| local.to_string());
        unit.export(exported.as_str(), expression)?;
    }
    for node in semantic.nodes().iter() {
        let AstKind::ImportExpression(expr) = node.kind() else {
            continue;
        };
        let Expression::StringLiteral(specifier) = expr.source.get_inner_expression() else {
            bail!("dynamic import requires a literal project module name")
        };
        ensure!(
            expr.phase.is_none() && expr.options.as_ref().is_none_or(json_attributes),
            "unsupported dynamic import options"
        );
        let name = specifier.value.as_str().context("invalid module name")?;
        let module = Import::resolve(resolver, path, paths, name, expr.options.is_some())?;
        let expression = match module {
            Import::Builtin(_) => "Promise.resolve(__chTestAPI)".to_owned(),
            Import::File(i) => format!("__chDynamic(__chLoad{i},()=>__chModule{i})"),
        };
        edits.push((expr.span, expression));
    }
    unit.body = rewrite(source, edits)?;
    Ok(unit)
}

// Walk star re-exports iteratively, stopping cycles and excluding
// defaults. An explicit export of the same name always has priority.
fn exports(units: &[Unit], index: usize) -> Result<BTreeMap<String, String>> {
    let unit = &units[index];
    let mut fields = unit.exports.clone();
    let mut seen = BTreeSet::from([index]);
    let mut pending = unit.stars.clone();
    let mut bytes = 0;
    while let Some(next) = pending.pop() {
        if !seen.insert(next) {
            continue;
        }
        pending.extend_from_slice(&units[next].stars);
        for key in units[next].exports.keys() {
            if key != "default" && !unit.exports.contains_key(key) {
                bytes += key.len() + 24;
                ensure!(bytes <= SOURCE_BYTES, "linked test exceeds 128 KiB");
                ensure!(
                    fields
                        .insert(
                            key.clone(),
                            format!("__chModule{next}[{}]", serde_json::to_string(key)?)
                        )
                        .is_none(),
                    "ambiguous test export {key}"
                );
            }
        }
    }
    Ok(fields)
}

pub(super) fn module(
    root: &Path,
    path: &Path,
    tsconfig: Option<&Path>,
    external: &External,
) -> Result<Program> {
    let mut resolver = Resolver::new(root, tsconfig, external)?;
    let mut paths = vec![path.to_owned()];
    let mut units = vec![];
    let mut sources = vec![];
    let mut bytes = 0;
    while units.len() < paths.len() {
        let path = paths[units.len()].clone();
        let text = read(&path)?;
        bytes += text.len();
        ensure!(bytes <= SOURCE_BYTES, "test module graph exceeds 128 KiB");
        let mut source = Source {
            file: path.to_str().context("invalid test file name")?.to_owned(),
            text,
            first: 0,
            columns: vec![],
        };
        units.push(
            parse(&mut resolver, &path, &mut paths, &mut source)
                .with_context(|| format!("linking {}", path.display()))?,
        );
        sources.push(source);
    }
    // Install each namespace before evaluating its dependencies. Getters
    // keep the module's own lexical bindings alive even in an import cycle.
    // Cache the completion promise separately from the live namespace.
    // Static cycles can see partial exports. Concurrent dynamic imports
    // must wait for initialization (including top-level await) or observe
    // the very same failure. Keep all helpers on the prefix line.
    let mut code = concat!(
        "function __chImport(value){return value}",
        "async function __chDynamic(load,read){await Promise.resolve();await load();return read()}"
    )
    .to_owned();
    for i in 0..units.len() {
        writeln!(
            &mut code,
            "let __chModule{i},__chReady{i};function __chLoad{i}(stack=[]){{if(!stack.includes({i}))return __chReady{i}??=__chInit{i}([...stack,{i}])}}"
        )?;
    }
    let mut line = units.len() as u32 + 1;
    let mut required = vec![BTreeSet::new(); units.len()];
    for unit in &units {
        for (i, key) in &unit.required {
            required[*i].insert(key);
        }
    }
    for (i, unit) in units.iter().enumerate() {
        let fields = exports(&units, i)?;
        for key in &required[i] {
            ensure!(
                fields.contains_key(*key),
                "unknown test import {key} from {}",
                paths[i].display()
            );
        }
        write!(
            &mut code,
            "async function __chInit{i}(__chChain){{__chModule{i}={{"
        )?;
        for (key, expr) in fields {
            write!(
                &mut code,
                "get {}(){{return {expr}}},",
                serde_json::to_string(&key)?
            )?;
        }
        code.push_str("};");
        for dep in &unit.imports {
            write!(&mut code, "await __chLoad{dep}(__chChain);")?;
        }
        code.push('\n');
        sources[i].first = line + 1;
        code.push_str(&unit.body);
        code.push_str("\n}\n");
        line += unit.body.matches('\n').count() as u32 + 3;
        ensure!(code.len() <= SOURCE_BYTES, "linked test exceeds 128 KiB");
    }
    code.push_str("await __chLoad0();");
    Ok(Program {
        code,
        sources: sources.into(),
        literals: units.into_iter().map(|unit| unit.literals).collect(),
    })
}

// A host can supply several page hooks. Link each entry under its own
// directory so an unrelated hook cannot widen the import root. Separate
// lexical blocks keep module namespaces private, while the same page
// object carries method overrides from one hook to the next.
pub(crate) fn page_modules(paths: &[PathBuf]) -> Result<(String, Arc<[Source]>)> {
    ensure!(
        paths.len() <= 64,
        "use at most 64 page initialization modules"
    );
    let mut linked = String::from("await __chInitialize(async page=>{");
    let mut sources = Vec::new();
    for path in paths {
        let path = std::path::absolute(path)?;
        // The import resolver checks canonical paths. In particular,
        // Windows may give canonical files a verbatim path prefix.
        let root = path
            .parent()
            .context("expected a page initialization file")?
            .canonicalize()?;
        let entry = root.join(
            path.file_name()
                .context("missing initialization filename")?,
        );
        let path = existing(&root, &entry)?
            .with_context(|| format!("missing page initialization file {}", path.display()))?;
        let mut program = module(&root, &path, None, &External::default())?;
        linked.push_str("{\n");
        let offset = linked.matches('\n').count() as u32;
        for source in Arc::get_mut(&mut program.sources).unwrap() {
            source.first += offset;
            sources.push(std::mem::take(source));
        }
        linked.push_str(&program.code);
        linked.push_str("\nif(typeof __chModule0.default!=='function')throw Error('expected a default page initialization function');await __chModule0.default({page});\n}\n");
        ensure!(
            linked.len() <= SOURCE_BYTES,
            "linked page hooks exceed 128 KiB"
        );
    }
    linked.push_str("});\n");
    Ok((linked, sources.into()))
}

/// Resolve the object pattern of a callback, including aliases, nested
/// bindings, defaults and TypeScript annotations. No other part of the
/// function is evaluated to decide which fixtures to set up.
pub(super) fn dependencies(source: &str) -> Result<Vec<String>> {
    let arena = Allocator::default();
    let source = format!("({source}\n)");
    let parsed = Parser::new(&arena, &source, SourceType::ts()).parse();
    ensure!(
        parsed.diagnostics.errors().next().is_none(),
        "cannot parse fixture callback"
    );
    let Some(Statement::ExpressionStatement(expr)) = parsed.program.body.first() else {
        bail!("expected a fixture callback")
    };
    let params = match expr.expression.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) => &f.params,
        Expression::FunctionExpression(f) => &f.params,
        _ => bail!("expected a fixture function"),
    };
    let Some(param) = params.items.first() else {
        return Ok(Vec::new());
    };
    let BindingPattern::ObjectPattern(pattern) = &param.pattern else {
        bail!(
            "a test or fixture must destructure its first parameter, for example ({{ page }}) => ..."
        )
    };
    ensure!(
        pattern.rest.is_none(),
        "name the required fixtures explicitly"
    );
    pattern
        .properties
        .iter()
        .map(|p| {
            ensure!(!p.computed, "fixture names must be static");
            Ok(p.key
                .static_name()
                .context("expected a fixture name")?
                .as_str()
                .context("invalid fixture name")?
                .to_string())
        })
        .collect()
}

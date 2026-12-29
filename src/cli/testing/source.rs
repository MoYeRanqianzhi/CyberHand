//! Link test modules before entering the interpreter. Only the embedded
//! APIs and project files under the configuration root exist.
//! Neither a package manager nor a host module loader runs user code.
use super::{discover::External, inline::Literal, tsconfig::Resolver};
use crate::{
    agent::files,
    script::{SOURCE_BYTES, Script, Source, library::Library},
};
use anyhow::{Context, Result, bail, ensure};
use oxc_allocator::Allocator;
use oxc_ast::{
    AstKind,
    ast::{
        Argument, BindingPattern, Declaration, ExportDefaultDeclarationKind as DefaultExport,
        Expression, ImportDeclarationSpecifier as Specifier, ObjectPropertyKind, Statement,
        VariableDeclarationKind, WithClause,
    },
};
use oxc_parser::{ParseOptions, Parser};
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

// Match ordinary drive paths against Rust's canonical root
// lexically. Never probe arbitrary client paths or network shares.
pub(super) fn display_path(file: &Path) -> &Path {
    #[cfg(windows)]
    if let Some(plain) = file.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && Path::new(plain).is_absolute()
    {
        return Path::new(plain);
    }
    file
}

pub(super) fn read(path: &Path) -> Result<String> {
    let mut content = String::new();
    files::regular(path)?
        .take(SOURCE_BYTES as u64 + 1)
        .read_to_string(&mut content)?;
    ensure!(content.len() <= SOURCE_BYTES, "test source exceeds 128 KiB");
    Ok(content)
}

const EXTENSIONS: [&str; 9] = ["ts", "js", "mts", "mjs", "cts", "cjs", "tsx", "jsx", "json"];
const API: [&str; 14] = [
    "test",
    "mergeTests",
    "mergeExpects",
    "defineConfig",
    "expect",
    "devices",
    "chromium",
    "firefox",
    "webkit",
    "_electron",
    "_android",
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
        stylesheet(&path)
            || path
                .extension()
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
    if stylesheet(&path) {
        return existing(root, &path);
    }
    let mut candidates = vec![];
    if let Some(ext) = path
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| EXTENSIONS.contains(s))
    {
        candidates.push(path.clone());
        if let Some(ts) = match ext {
            "js" => Some("ts"),
            "jsx" => Some("tsx"),
            "mjs" => Some("mts"),
            "cjs" => Some("cts"),
            _ => None,
        } {
            candidates.push(path.with_extension(ts));
            if ext == "js" {
                candidates.push(path.with_extension("tsx"));
                candidates.push(path.with_extension("jsx"));
            }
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

// Render only the linked bytes, keeping both the line width and the
// number of lines small enough for nested errors and report archives.
// Preserve indentation tabs so the caret aligns in a source viewer.
fn snippet(source: &str, line: u32, column: u32) -> String {
    let mut out = String::new();
    let line = line as usize;
    for (index, text) in source
        .lines()
        .enumerate()
        .skip(line.saturating_sub(3))
        .take(5)
    {
        let current = index + 1 == line;
        let marker = if current { '>' } else { ' ' };
        let text = &text[..text.floor_char_boundary(text.len().min(384))];
        let _ = writeln!(out, "{marker} {:4} | {text}", index + 1);
        if current {
            let offset = column.saturating_sub(1) as usize;
            if offset <= text.len() {
                let pad = text
                    .chars()
                    .take(offset)
                    .map(|c| if c == '\t' { '\t' } else { ' ' })
                    .collect::<String>();
                let _ = writeln!(out, "       | {pad}^");
            }
        }
    }
    out.truncate(out.len().saturating_sub(1));
    out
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
        if let Some(cause) = error.get_mut("cause") {
            self.map_error(cause);
        }
        let Some(stack) = error.get("stack").and_then(Value::as_str) else {
            return;
        };
        static FRAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"<program>:(\d{1,9}):(\d{1,9})").unwrap()
        });
        let mut output = String::new();
        let mut location = None;
        let mut pos = 0;
        for frame in FRAME.captures_iter(stack) {
            let (Ok(line), Ok(column)) = (frame[1].parse(), frame[2].parse()) else {
                continue;
            };
            let (file, line, column) = Source::locate(&self.sources, line, column);
            if line == 0 || line as usize > file.text.lines().count() {
                continue;
            }
            location.get_or_insert_with(|| {
                (
                    serde_json::json!({"file":file.file,"line":line,"column":column}),
                    snippet(&file.text, line, column),
                )
            });
            let span = frame.get(0).unwrap();
            output.push_str(&stack[pos..span.start()]);
            let _ = write!(output, "{}:{line}:{column}", file.file);
            pos = span.end();
            if output.len() >= 8192 {
                break;
            }
        }
        if let Some((location, snippet)) = location {
            output.push_str(&stack[pos..]);
            output.truncate(output.floor_char_boundary(8192));
            error["stack"] = Value::String(output);
            error["location"] = location;
            error["snippet"] = Value::String(snippet);
        }
    }

    pub fn reporter(&self, args: Value) -> Result<Script> {
        // Each listener gets fresh state from the same checked module graph.
        // Keep the prefix on the same line to preserve module locations.
        let code = [
            "const console=__chReportConsole();",
            &self.code,
            include_str!("reporter.js"),
        ]
        .concat();
        Script::reporter(code, args, self.sources.clone())
    }

    pub fn script(&self, args: Value, tail: &str) -> Result<Script> {
        let mut code = self.code.clone();
        code.push_str(tail);
        Script::test_program(code, args, self.sources.clone())
    }
}

// A script always has the built-in browser API. Only an explicit
// source directory adds a resolver, and it has no connection to the
// directory used for browser uploads, downloads or other artifacts.
enum Modules<'a> {
    Tests(Resolver<'a>),
    Script(Option<Resolver<'a>>),
}

impl<'a> Modules<'a> {
    fn project(&mut self) -> Result<&mut Resolver<'a>> {
        match self {
            Self::Tests(r) | Self::Script(Some(r)) => Ok(r),
            Self::Script(None) => {
                bail!("run only imports built-in modules. Use --module-root for project modules")
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Import {
    Builtin(bool),
    Library(Library),
    File(usize),
}

impl Import {
    /// Every possible target belongs to the checked source graph.
    /// A dynamic import discovers the file now but evaluates it only
    /// when execution reaches the expression in its own interpreter.
    fn resolve(
        unit: &mut Unit,
        resolver: &mut Modules<'_>,
        file: &Path,
        paths: &mut Vec<PathBuf>,
        name: &str,
        json: bool,
    ) -> Result<Self> {
        if let Some(library) = Library::named(name) {
            ensure!(!json, "expected JSON module {name}");
            unit.libraries.insert(library);
            return Ok(Import::Library(library));
        }
        match name {
            "@playwright/test" | "playwright/test" | "cyberhand/test" | "playwright"
            | "playwright-core" => {
                ensure!(!json, "expected JSON module {name}");
                Ok(Import::Builtin(
                    matches!(resolver, Modules::Script(_))
                        || matches!(name, "playwright" | "playwright-core"),
                ))
            }
            _ => {
                let path = resolver.project()?.resolve(file, name)?;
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
            Self::Library(library) => library.binding().into(),
            Self::File(i) => format!("__chModule{i}"),
        }
    }

    fn provides(self, field: &str) -> bool {
        !matches!(self, Self::Builtin(true))
            || !matches!(
                field,
                "test" | "mergeTests" | "mergeExpects" | "defineConfig"
            )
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
                if !self.provides(field) {
                    bail!("use ch test and import {field} from @playwright/test")
                }
                Ok(format!("__chTestAPI.{field}"))
            }
            Self::Library(library) => {
                if field == "default" {
                    return Ok(self.namespace());
                }
                ensure!(
                    library.fields().contains(&field),
                    "unknown utility import {field}"
                );
                Ok(format!("{}.{field}", library.binding()))
            }
            Self::File(i) => {
                unit.required.push((i, field.to_owned()));
                Ok(format!("__chModule{i}[{}]", serde_json::to_string(field)?))
            }
        }
    }
}

// A CommonJS wrapper contains values, never a host require function.
// Its export object is installed before execution so cycles can observe
// writes made by the first module before requiring the next one.
#[derive(Default)]
struct CommonJs {
    module: bool,
    exports: bool,
    test: bool,
    dirname: bool,
    filename: bool,
    requires: BTreeSet<usize>,
}

impl CommonJs {
    fn active(&self) -> bool {
        self.module || self.exports
    }

    fn bindings(&self, index: usize, path: &Path, code: &mut String) -> Result<()> {
        if self.active() {
            write!(code, "__chCommon{index}={{exports:{{}}}};")?;
            if self.module {
                write!(code, "let module=__chCommon{index};")?;
            }
            if self.exports {
                write!(code, "let exports=__chCommon{index}.exports;")?;
            }
        }
        if self.filename {
            write!(code, "const __filename={};", serde_json::to_string(path)?)?;
        }
        if self.dirname {
            write!(
                code,
                "const __dirname={};",
                serde_json::to_string(path.parent().context("missing module directory")?)?
            )?;
        }
        Ok(())
    }
}

/// A synchronous require can load ordinary ES modules too. Only the
/// target and its static imports must be synchronous. Modules pulled
/// in later with import() keep their own asynchronous initialization.
fn synchronous(units: &[Unit], paths: &[PathBuf]) -> Result<BTreeSet<usize>> {
    let mut sync = BTreeSet::new();
    let mut pending = units
        .iter()
        .flat_map(|unit| unit.common.requires.iter().copied())
        .collect::<Vec<_>>();
    while let Some(i) = pending.pop() {
        if sync.insert(i) {
            ensure!(
                !units[i].top_level_await,
                "cannot require a module with top-level await: {}",
                paths[i].display()
            );
            pending.extend_from_slice(&units[i].imports);
        }
    }
    Ok(sync)
}

#[derive(Default)]
struct Unit {
    common: CommonJs,
    libraries: BTreeSet<Library>,
    import_meta: bool,
    top_level_await: bool,
    resources: Option<bool>,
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
        resolver: &mut Modules<'_>,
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
        let module = Import::resolve(self, resolver, file, paths, name, json.is_some())?;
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
fn rewrite(
    text: &str,
    columns: &mut Vec<(u32, u32, u32)>,
    mut edits: Vec<(Span, String)>,
) -> Result<String> {
    // Insert scope and initializer prefixes before any import reference
    // replaced at the same position. Preserve the order of nested edits.
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut body = String::new();
    let mut pos = 0;
    let (mut line, mut from, mut to) = (1, 1, 1);
    for (span, replacement) in edits {
        ensure!(
            pos <= span.start as usize,
            "overlapping test module bindings"
        );
        let before = &text[pos..span.start as usize];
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
        let old = span.source_text(text);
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
        columns.push((line, from, to));
        pos = span.end as usize;
    }
    body.push_str(&text[pos..]);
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

// Psychoscript parses resource declarations as lexical bindings. Lower
// them before entering the VM so return, throw, break and continue all
// run the same cleanup. Each initializer registers immediately, including
// the first one in a declaration whose second initializer later throws.
fn resource_block(id: u32, asynchronous: bool) -> (String, String) {
    let var = format!("__chResource{id}");
    let release = if asynchronous {
        format!("await {var}.closeAsync()")
    } else {
        format!("{var}.close()")
    };
    (
        format!("const {var}=__chResources();try{{"),
        format!("}}catch(e){{{var}.fail(e)}}finally{{{release}}}"),
    )
}

fn resources(
    declaration: &oxc_ast::ast::VariableDeclaration<'_>,
    parent: AstKind<'_>,
    module: &mut Option<bool>,
    blocks: &mut BTreeMap<(u32, u32), bool>,
    edits: &mut Vec<(Span, String)>,
) -> Result<()> {
    let asynchronous = declaration.kind == VariableDeclarationKind::AwaitUsing;
    let first = &declaration.declarations[0];
    edits.push((
        Span::new(declaration.span.start, first.id.span().start),
        "const ".into(),
    ));
    let span = match parent {
        AstKind::Program(_) => {
            *module.get_or_insert(false) |= asynchronous;
            None
        }
        AstKind::FunctionBody(body) => Some(body.span),
        AstKind::BlockStatement(block) => Some(block.span),
        AstKind::ForOfStatement(stmt) => {
            // An iteration owns its value only until the next continue.
            let body = stmt.body.span();
            let id = declaration.span.start;
            let name = first
                .id
                .get_identifier_name()
                .context("expected a resource name")?;
            let (open, close) = resource_block(id, asynchronous);
            edits.push((
                Span::new(body.start, body.start),
                format!("{{{open}__chResource{id}.take({name},{asynchronous});"),
            ));
            edits.push((Span::new(body.end, body.end), format!("{close}}}")));
            return Ok(());
        }
        _ => bail!("use a block for this resource declaration"),
    };
    let id = if let Some(block) = span {
        *blocks.entry((block.start, block.end)).or_default() |= asynchronous;
        block.start
    } else {
        0
    };
    for binding in &declaration.declarations {
        let init = binding
            .init
            .as_ref()
            .context("resource requires an initializer")?
            .span();
        edits.push((
            Span::new(init.start, init.start),
            format!("__chResource{id}.take("),
        ));
        edits.push((Span::new(init.end, init.end), format!(",{asynchronous})")));
    }
    Ok(())
}

// Retain sites in original byte coordinates. Patch generation operates
// on the user's source and must never edit compiler-generated JavaScript.
fn original_sites(
    semantic: &oxc_semantic::Semantic<'_>,
    steps: &mut Vec<(u32, u32)>,
) -> Vec<Literal> {
    let mut literals = Vec::new();
    for node in semantic.nodes().iter() {
        if let Some(literal) = Literal::from_node(node.kind()) {
            literals.push(literal)
        }
        if let AstKind::CallExpression(call) = node.kind()
            && call.callee.get_member_expr().is_some_and(|member| {
                member.static_property_name().and_then(|s| s.as_str()) == Some("step")
            })
        {
            steps.push((call.span.start, call.span.end));
        }
    }
    literals
}

// Transform before linking. Imports introduced by the compiler (e.g. a
// JSX runtime) go through the same resolver as explicit project imports.
// The interpreter only receives source. No compiler plugin runs user code.
fn compile(
    resolver: &mut Modules<'_>,
    path: &Path,
    source: &mut Source,
    kind: SourceType,
    entry: bool,
) -> Result<(String, Vec<Literal>)> {
    let settings = match resolver {
        Modules::Tests(project) | Modules::Script(Some(project)) => project.emit(path)?,
        Modules::Script(None) => Default::default(),
    };
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source.text, kind)
        .with_options(ParseOptions {
            allow_return_outside_function: entry,
            ..Default::default()
        })
        .parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        bail!("{error}")
    }
    let mut program = parsed.program;
    let analysis = SemanticBuilder::new()
        .with_build_nodes(true)
        .with_check_syntax_error(true)
        .with_enum_eval(true)
        .build(&program);
    if let Some(error) = analysis.diagnostics.errors().next() {
        bail!("{error}")
    }
    let literals = original_sites(&analysis.semantic, &mut source.steps);
    let transformed = oxc_transformer::Transformer::new(&allocator, path, &settings.options())
        .build_with_scoping(analysis.semantic.into_scoping(), &mut program);
    if let Some(error) = transformed.diagnostics.errors().next() {
        bail!("{error}")
    }
    let js = oxc_codegen::Codegen::new()
        .with_options(oxc_codegen::CodegenOptions {
            source_map_path: Some(path.to_owned()),
            ..Default::default()
        })
        .build(&program);
    ensure!(
        js.code.len() <= SOURCE_BYTES,
        "compiled test exceeds 128 KiB"
    );
    if let Some(map) = js.map {
        source.mappings.extend(
            map.get_tokens()
                .filter(|t| t.get_source_id().is_some())
                .map(|t| {
                    (
                        t.get_dst_line() + 1,
                        t.get_dst_col() + 1,
                        t.get_src_line() + 1,
                        t.get_src_col() + 1,
                    )
                }),
        );
    }
    Ok((js.code, literals))
}

fn stylesheet(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("css" | "less" | "scss")
    )
}

fn parse(
    resolver: &mut Modules<'_>,
    path: &Path,
    paths: &mut Vec<PathBuf>,
    source: &mut Source,
) -> Result<Unit> {
    if stylesheet(path) {
        // Resolve and track the file but never evaluate its contents.
        return Ok(Unit {
            exports: BTreeMap::from([("default".into(), "__chData".into())]),
            body: "const __chData={};".into(),
            ..Unit::default()
        });
    }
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
    let entry = matches!(resolver, Modules::Script(_)) && path == paths[0];
    let external = match resolver {
        Modules::Tests(r) => r.external.matches(path),
        Modules::Script(_) => false,
    };
    let kind = if external {
        SourceType::mjs()
    } else {
        SourceType::from_path(path)?.with_module(true)
    };
    // A run entry is the body of an async function. Its imports are
    // hoisted like a module, but its return value belongs to the host.
    let compiled = if kind.is_typescript() || kind.is_jsx() {
        Some(compile(resolver, path, source, kind, entry)?)
    } else {
        None
    };
    let (text, kind, literals) = match compiled {
        Some((ref code, literals)) => (code.as_str(), SourceType::mjs(), Some(literals)),
        None => (source.text.as_str(), kind, None),
    };
    let parsed = Parser::new(&arena, text, kind)
        .with_options(ParseOptions {
            allow_return_outside_function: entry,
            ..Default::default()
        })
        .parse();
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
        literals: literals.unwrap_or_else(|| original_sites(&semantic, &mut source.steps)),
        ..Unit::default()
    };
    let mut edits = vec![];
    // Standalone recordings start their work in a trailing async IIFE.
    // The interpreter has no Node event loop keeping that promise alive.
    // Join it before run releases its browsers, while leaving the return
    // value opt-in and preserving concurrent work earlier in the script.
    if entry
        && let Some(Statement::ExpressionStatement(stmt)) = parsed
            .program
            .body
            .iter()
            .rev()
            .find(|statement| !matches!(statement, Statement::EmptyStatement(_)))
        && let Expression::CallExpression(call) = stmt.expression.get_inner_expression()
        && match call.callee.get_inner_expression() {
            Expression::ArrowFunctionExpression(function) => function.r#async,
            Expression::FunctionExpression(function) => function.r#async && !function.generator,
            _ => false,
        }
    {
        let start = stmt.span.start;
        edits.push((Span::new(start, start), ";await ".to_owned()));
        unit.top_level_await = true;
    }
    let mut blocks = BTreeMap::new();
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
                    let fields = match module {
                        Import::Library(library) => library.fields(),
                        _ => &API,
                    };
                    for &field in fields {
                        if !module.provides(field) {
                            continue;
                        }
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
    // Only unbound Node globals belong to the module wrapper. A parameter
    // or local named require, exports, or module keeps its JS meaning.
    for node in semantic.nodes().iter() {
        match node.kind() {
            AstKind::ImportMeta(meta) => {
                unit.import_meta = true;
                edits.push((meta.span, "__chMeta".to_owned()));
            }
            AstKind::IdentifierReference(id) if semantic.is_reference_to_global_variable(id) => {
                match id.name.as_str() {
                    "module" => unit.common.module = true,
                    "exports" => unit.common.exports = true,
                    "__filename" => unit.common.filename = true,
                    "__dirname" => unit.common.dirname = true,
                    _ => {}
                }
            }
            AstKind::CallExpression(call) => {
                let Expression::Identifier(id) = call.callee.get_inner_expression() else {
                    continue;
                };
                if id.name != "require" || !semantic.is_reference_to_global_variable(id) {
                    continue;
                }
                let [Argument::StringLiteral(specifier)] = call.arguments.as_slice() else {
                    bail!("require needs a literal project module name")
                };
                let name = specifier.value.as_str().context("invalid module name")?;
                let replacement =
                    match Import::resolve(&mut unit, resolver, path, paths, name, false)? {
                        module @ (Import::Builtin(true) | Import::Library(_)) => module.namespace(),
                        Import::Builtin(false) => {
                            unit.common.test = true;
                            "__chRequireTest()".to_string()
                        }
                        Import::File(i) => {
                            unit.common.requires.insert(i);
                            format!("__chRequire{i}()")
                        }
                    };
                edits.push((call.span, replacement));
            }
            AstKind::AwaitExpression(_)
            | AstKind::ForOfStatement(_)
            | AstKind::VariableDeclaration(_) => {
                if let AstKind::VariableDeclaration(v) = node.kind()
                    && matches!(
                        v.kind,
                        VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
                    )
                {
                    resources(
                        v,
                        semantic.nodes().parent_kind(node.id()),
                        &mut unit.resources,
                        &mut blocks,
                        &mut edits,
                    )?;
                }
                let is_await = match node.kind() {
                    AstKind::ForOfStatement(f) => f.r#await,
                    AstKind::VariableDeclaration(v) => {
                        v.kind == VariableDeclarationKind::AwaitUsing
                    }
                    _ => true,
                };
                if is_await
                    && !semantic.nodes().ancestor_kinds(node.id()).any(|kind| {
                        matches!(
                            kind,
                            AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)
                        )
                    })
                {
                    unit.top_level_await = true;
                }
            }
            _ => {}
        }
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
        let module = Import::resolve(
            &mut unit,
            resolver,
            path,
            paths,
            name,
            expr.options.is_some(),
        )?;
        let expression = match module {
            Import::Builtin(_) | Import::Library(_) => {
                format!("Promise.resolve({})", module.namespace())
            }
            Import::File(i) => format!("__chDynamic(__chLoad{i},()=>__chModule{i})"),
        };
        edits.push((expr.span, expression));
    }
    for ((start, end), asynchronous) in blocks {
        let (open, close) = resource_block(start, asynchronous);
        edits.push((Span::new(start + 1, start + 1), open));
        edits.push((Span::new(end - 1, end - 1), close));
    }
    unit.body = rewrite(text, &mut source.columns, edits)?;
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
    link(
        Modules::Tests(Resolver::new(root, tsconfig, external)?),
        path,
        None,
    )
}

/// Link the entry bytes supplied by the caller, never re-opening the
/// script based on a name it can influence. Without a project root the
/// display name is not a filesystem authority, even for dynamic imports.
pub(crate) fn run_modules(
    text: String,
    file: Option<&str>,
    root: Option<&Path>,
) -> Result<(String, Arc<[Source]>)> {
    let name = file.unwrap_or("run.js");
    let mut path = PathBuf::from(name);
    let external = External::default();
    let project = if let Some(root) = root {
        ensure!(root.is_dir(), "expected a module root directory");
        if file.is_some() && name != "-" {
            path = path.canonicalize()?;
            ensure!(path.starts_with(root), "run entry outside module root");
        } else {
            path = root.join("<stdin>.js");
        }
        Some(Resolver::new(root, None, &external)?)
    } else {
        // Stdin, browser function labels and extensionless scripts are
        // JavaScript unless the caller supplies a TypeScript filename.
        if !path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| EXTENSIONS.contains(&s) && s != "json")
        {
            path = PathBuf::from("run.js");
        }
        None
    };
    let result = link(Modules::Script(project), &path, Some(text))?;
    Ok((result.code, result.sources))
}

fn link(mut resolver: Modules<'_>, path: &Path, mut entry: Option<String>) -> Result<Program> {
    let run = entry.is_some();
    let mut paths = vec![path.to_owned()];
    let mut units = vec![];
    let mut sources = vec![];
    let mut bytes = 0;
    while units.len() < paths.len() {
        let path = paths[units.len()].clone();
        let text = match entry.take() {
            Some(text) => text,
            None => read(&path)?,
        };
        bytes += text.len();
        ensure!(bytes <= SOURCE_BYTES, "test module graph exceeds 128 KiB");
        let mut source = Source {
            file: path.to_str().context("invalid test file name")?.to_owned(),
            text,
            first: 0,
            columns: vec![],
            mappings: vec![],
            steps: vec![],
        };
        units.push(
            parse(&mut resolver, &path, &mut paths, &mut source)
                .with_context(|| format!("linking {}", path.display()))?,
        );
        // Mere occurrences of "import" in strings or comments should
        // not give an ordinary script a module wrapper or Node globals.
        if run
            && sources.is_empty()
            && source.columns.is_empty()
            && !units[0].common.dirname
            && !units[0].common.filename
            && !units[0].common.active()
        {
            source.first = 1;
            return Ok(Program {
                code: units.pop().unwrap().body,
                sources: Arc::from([source]),
                literals: vec![],
            });
        }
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
    if run {
        // A default import and a namespace import share one browser API.
        // Keep the circular default non-enumerable for JSON results.
        code.push_str("const __chTestAPI={chromium,firefox,webkit,_electron,_android,expect,selectors,devices,request,errors};Object.defineProperty(__chTestAPI,'default',{get:()=>__chTestAPI});");
    }
    // Inline code has no ambient host directory. File-backed scripts
    // and projects resolve relative names against the source they own.
    let base = match &resolver {
        Modules::Tests(project) | Modules::Script(Some(project)) => project.root,
        Modules::Script(None) => path.parent().unwrap_or(Path::new(".")),
    };
    for library in units
        .iter()
        .flat_map(|u| &u.libraries)
        .collect::<BTreeSet<_>>()
    {
        library.declare(&mut code, display_path(base))?;
    }
    let sync = synchronous(&units, &paths)?;
    if units.iter().any(|u| u.common.test) {
        // Playwright's test export is both callable and destructurable.
        // Expose just the public API, keeping runner methods private.
        // The two self references must stay out of Object.assign's
        // value traversal. Resolve them only on property access.
        code.push_str("function __chRequireTest(){const t=__chTestAPI.test;if(t.test===t)return t;Object.assign(t,{");
        for key in API {
            if key != "test" {
                write!(code, "{key}:__chTestAPI.{key},")?;
            }
        }
        code.push_str("});for(const name of ['default','test'])Object.defineProperty(t,name,{get:()=>t});return t}");
    }
    for (i, unit) in units.iter().enumerate() {
        if unit.common.active() {
            write!(&mut code, "let __chCommon{i};")?;
        }
        if sync.contains(&i) {
            // Remove a failed synchronous module from the interpreter's
            // cache. A later require may retry it, as in CommonJS.
            write!(
                &mut code,
                "let __chModule{i};function __chLoad{i}(stack=[]){{if(__chModule{i})return;try{{__chInit{i}([...stack,{i}])}}catch(e){{__chModule{i}=undefined;throw e}}}}"
            )?;
            write!(
                &mut code,
                "function __chRequire{i}(){{__chLoad{i}();return "
            )?;
            if unit.common.active() {
                writeln!(&mut code, "__chCommon{i}.exports}}")?;
            } else if stylesheet(&paths[i]) || paths[i].extension().is_some_and(|s| s == "json") {
                writeln!(&mut code, "__chModule{i}.default}}")?;
            } else {
                writeln!(&mut code, "__chModule{i}}}")?;
            }
        } else {
            writeln!(
                &mut code,
                "let __chModule{i},__chReady{i};function __chLoad{i}(stack=[]){{if(!stack.includes({i}))return __chReady{i}??=__chInit{i}([...stack,{i}])}}"
            )?;
        }
    }
    let mut line = units.len() as u32 + 1;
    let mut required = vec![BTreeSet::new(); units.len()];
    for unit in &units {
        for (i, key) in &unit.required {
            required[*i].insert(key);
        }
    }
    for (i, unit) in units.iter().enumerate() {
        let mut fields = exports(&units, i)?;
        if unit.common.active() {
            fields.entry("default".into()).or_insert_with(|| format!("__chCommon{i}.exports?.__esModule?__chCommon{i}.exports.default:__chCommon{i}.exports"));
        }
        for key in &required[i] {
            ensure!(
                fields.contains_key(*key) || unit.common.active(),
                "unknown test import {key} from {}",
                paths[i].display()
            );
        }
        let asynchronous = !sync.contains(&i);
        if asynchronous {
            code.push_str("async ");
        }
        write!(&mut code, "function __chInit{i}(__chChain){{")?;
        // Export getters must be inside the same lexical scope as the
        // declarations they read, including after a module has returned.
        let scope = unit.resources.map(|a| resource_block(0, a));
        if let Some((open, _)) = &scope {
            code.push_str(open)
        }
        let path = display_path(&paths[i]);
        unit.common.bindings(i, path, &mut code)?;
        if unit.import_meta {
            // A synthetic source name is a label, never a route back to
            // the launcher's directory or a file-loading primitive.
            let url = reqwest::Url::from_file_path(path)
                .map(|url| url.to_string())
                .unwrap_or_else(|_| "cyberhand:run".to_owned());
            let meta = serde_json::json!({"url":url, "filename":path, "dirname":path.parent(), "main":run && i==0});
            write!(code, "const __chMeta={meta};")?;
        }
        write!(&mut code, "__chModule{i}={{")?;
        for (key, expr) in fields {
            write!(
                &mut code,
                "get {}(){{return {expr}}},",
                serde_json::to_string(&key)?
            )?;
        }
        code.push_str("};");
        for dep in &unit.imports {
            if asynchronous {
                code.push_str("await ");
            }
            write!(&mut code, "__chLoad{dep}(__chChain);")?;
        }
        code.push('\n');
        sources[i].first = line + 1;
        code.push_str(&unit.body);
        code.push('\n');
        if unit.common.active() {
            // Named imports are views of enumerable exports. Don't copy
            // untrusted keys onto Object.prototype or call user getters
            // while constructing the namespace.
            write!(
                &mut code,
                ";for(const key of Object.keys(__chCommon{i}.exports??{{}}))if(!Object.prototype.hasOwnProperty.call(__chModule{i},key))Object.defineProperty(__chModule{i},key,{{enumerable:true,get:()=>__chCommon{i}.exports[key]}});"
            )?;
        }
        if let Some((_, close)) = scope {
            code.push_str(&close)
        }
        code.push_str("}\n");
        line += unit.body.matches('\n').count() as u32 + 3;
        ensure!(code.len() <= SOURCE_BYTES, "linked test exceeds 128 KiB");
    }
    if run {
        // Imported modules initialize once. Keep the entry async even
        // when a dependency imports it back through a static cycle.
        ensure!(!sync.contains(&0), "cannot require the run entry");
        code.push_str("return await __chLoad0();");
    } else {
        code.push_str("await __chLoad0();");
    }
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
    let direct = format!("({source}\n)");
    let object;
    let mut parsed = Parser::new(&arena, &direct, SourceType::ts()).parse();
    // Function.toString() preserves method shorthand. A method only
    // parses inside an object literal. Never execute its key or body.
    if parsed.diagnostics.errors().next().is_some() {
        object = format!("({{{source}\n}})");
        parsed = Parser::new(&arena, &object, SourceType::ts()).parse();
        ensure!(
            parsed.diagnostics.errors().next().is_none(),
            "cannot parse fixture callback"
        );
    }
    let Some(Statement::ExpressionStatement(expr)) = parsed.program.body.first() else {
        bail!("expected a fixture callback")
    };
    let params = match expr.expression.get_inner_expression() {
        Expression::ArrowFunctionExpression(f) => &f.params,
        Expression::FunctionExpression(f) => &f.params,
        Expression::ObjectExpression(object)
            if let [ObjectPropertyKind::ObjectProperty(prop)] = object.properties.as_slice()
                && prop.method
                && let Expression::FunctionExpression(f) = &prop.value =>
        {
            &f.params
        }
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

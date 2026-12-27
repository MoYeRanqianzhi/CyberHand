//! Parse test imports at the host boundary. Only the embedded browser
//! and assertion library is addressable. Module names never reach a
//! command shell, a package manager or the host's module search path.
use anyhow::{Context, Result, bail, ensure};
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BindingPattern, Expression, ImportDeclarationSpecifier as Specifier, ImportOrExportKind,
    Statement,
};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use std::{fmt::Write, io::Read, path::Path};

pub(super) fn read(path: &Path) -> Result<String> {
    let mut content = String::new();
    std::fs::File::open(path)?
        .take(crate::script::SOURCE_BYTES as u64 + 1)
        .read_to_string(&mut content)?;
    ensure!(
        content.len() <= crate::script::SOURCE_BYTES,
        "test source exceeds 128 KiB"
    );
    Ok(content)
}

pub(super) fn module(path: &Path, config: bool) -> Result<String> {
    let source = read(path)?;
    let arena = Allocator::default();
    let kind = SourceType::from_path(path)?.with_module(true);
    let parsed = Parser::new(&arena, &source, kind).parse();
    if let Some(error) = parsed.diagnostics.errors().next() {
        bail!("{}: {error}", path.display());
    }
    let mut output = String::new();
    let mut pos = 0;
    for stmt in &parsed.program.body {
        let span = stmt.span();
        let mut end = span.end as usize;
        let mut replacement = String::new();
        match stmt {
            Statement::ImportDeclaration(item) => {
                let from = item.source.value.as_str().context("invalid module name")?;
                if item.import_kind != ImportOrExportKind::Type {
                    ensure!(
                        matches!(
                            from,
                            "@playwright/test"
                                | "playwright/test"
                                | "playwright"
                                | "cyberhand/test"
                        ),
                        "unsupported test module {from}. Import from @playwright/test or cyberhand/test"
                    );
                    for spec in item.specifiers.iter().flatten() {
                        match spec {
                            Specifier::ImportSpecifier(s) => {
                                if s.import_kind == ImportOrExportKind::Type {
                                    continue;
                                }
                                let field = s.imported.name();
                                ensure!(
                                    matches!(
                                        field.as_str(),
                                        "test"
                                            | "mergeTests"
                                            | "mergeExpects"
                                            | "defineConfig"
                                            | "expect"
                                            | "devices"
                                            | "chromium"
                                            | "firefox"
                                            | "webkit"
                                            | "request"
                                            | "selectors"
                                            | "errors"
                                    ),
                                    "unknown test import {field}"
                                );
                                write!(
                                    &mut replacement,
                                    "const {}=__chTestAPI.{field};",
                                    s.local.name
                                )?;
                            }
                            Specifier::ImportDefaultSpecifier(s) => {
                                let value = if from == "playwright" {
                                    "__chTestAPI"
                                } else {
                                    "__chTestAPI.test"
                                };
                                write!(&mut replacement, "const {}={value};", s.local.name)?;
                            }
                            Specifier::ImportNamespaceSpecifier(s) => {
                                write!(&mut replacement, "const {}=__chTestAPI;", s.local.name)?;
                            }
                        }
                    }
                }
            }
            Statement::ExportDefaultDeclaration(item) if config => {
                end = item.declaration.span().start as usize;
                replacement.push_str("return ");
            }
            _ => continue,
        }
        output.push_str(&source[pos..span.start as usize]);
        // Leave subsequent lines at their original numbers. In particular
        // a multiline import must not move the user's breakpoints.
        let lines = source[span.start as usize..end]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        output.extend(std::iter::repeat_n('\n', lines));
        output.push_str(&replacement);
        pos = end;
    }
    output.push_str(&source[pos..]);
    Ok(output)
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

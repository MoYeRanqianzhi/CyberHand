//! Locator descriptions and debugger expressions are data. Parse a
//! bounded chain of known calls and literals without evaluating SDK code.
use super::Language;
use crate::browser::server::selector;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub(in crate::browser::server) fn describe(selector: &str, lang: &Value) -> String {
    if let Some((_, description)) = selector.rsplit_once("internal:describe=")
        && let Ok(description) = serde_json::from_str::<String>(description)
    {
        return description;
    }
    let lang = Language::new(lang);
    let fallback = || format!("{}({})", lang.method("locator"), lang.quote(selector));
    let Ok(parts) = selector::read_portable(selector) else {
        return selector.into();
    };
    let mut chain = vec![];
    for frame in parts["frames"].as_array().unwrap() {
        let steps = frame.as_array().unwrap();
        if steps.len() != 1 || steps[0]["by"] != "css" {
            return fallback();
        }
        chain.push(format!(
            "{}({})",
            lang.method("frameLocator"),
            lang.quote(steps[0]["value"].as_str().unwrap_or_default())
        ));
    }
    for step in parts["target"].as_array().unwrap() {
        let value = step["value"].as_str().unwrap_or_default();
        let options = &step["options"];
        let Some(by) = step["by"].as_str() else {
            return fallback();
        };
        let method = match by {
            "css" | "xpath" => "locator",
            "role"
                if options
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| k == "name"))
                    && !options["name"].is_object() =>
            {
                let text =
                    lang.locator("", &[], value, options["name"].as_str().unwrap_or_default());
                chain.push(text[1..].to_owned());
                continue;
            }
            "nth" => {
                chain.push(match step["value"].as_i64() {
                    Some(0) => format!("{}()", lang.method("first")),
                    Some(-1) => format!("{}()", lang.method("last")),
                    _ => format!("{}({})", lang.method("nth"), step["value"]),
                });
                continue;
            }
            "text" => "getByText",
            "label" => "getByLabel",
            "testId" => "getByTestId",
            "title" => "getByTitle",
            "placeholder" => "getByPlaceholder",
            "altText" => "getByAltText",
            _ => return fallback(),
        };
        if !step["value"].is_string() {
            return fallback();
        }
        let exact = if options["exact"] == true && by != "testId" {
            match lang {
                Language::JavaScript => ", { exact: true }",
                Language::Python(_) => ", exact=True",
                _ => return fallback(),
            }
        } else {
            ""
        };
        chain.push(format!(
            "{}({}{exact})",
            lang.method(method),
            lang.quote(value)
        ));
    }
    chain.join(".")
}

fn literal(s: &str) -> Result<String> {
    let trimmed = s.trim();
    if trimmed.starts_with('"') {
        return Ok(serde_json::from_str(trimmed)?);
    }
    let body = trimmed
        .strip_prefix('\'')
        .and_then(|v| v.strip_suffix('\''))
        .context("expected a quoted locator value")?;
    let mut json = String::from("\"");
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let escaped = chars.next().context("unfinished locator escape")?;
                if escaped != '\'' {
                    json.push('\\')
                }
                json.push(escaped);
            }
            '"' => json.push_str("\\\""),
            '\'' => bail!("unexpected quote in locator"),
            _ => json.push(c),
        }
    }
    json.push('"');
    Ok(serde_json::from_str(&json)?)
}

// Split only at call boundaries. A regular expression may contain
// arbitrary punctuation, escaped slashes and slash characters in sets.
fn delimiter(s: &str, stop: char) -> usize {
    let mut quoted = None;
    let mut escape = false;
    let mut depth = 0i32;
    let mut class = false;
    let mut previous = None;
    for (i, c) in s.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == '\\' {
            escape = true;
            continue;
        }
        if let Some(q) = quoted {
            if q == '/' {
                if c == '[' {
                    class = true
                }
                if c == ']' {
                    class = false
                }
            }
            if c == q && !class {
                quoted = None
            }
        } else if matches!(c, '\'' | '"')
            || (c == '/' && matches!(previous, None | Some('(' | ':' | ',' | '=')))
        {
            quoted = Some(c)
        } else if c == stop && depth == 0 {
            return i;
        } else if matches!(c, '(' | '{' | '[') {
            depth += 1
        } else if matches!(c, ')' | '}' | ']') {
            depth -= 1
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }
    s.len()
}

fn matcher(raw: &str) -> Result<Value> {
    let raw = raw.trim();
    if raw.starts_with('/') {
        let (value, _) = selector::matcher(raw)?;
        ensure!(value.is_object(), "invalid locator regex");
        return Ok(value);
    }
    // These constructors are recognized as data forms. No expression,
    // interpolation, user-defined method or source module is evaluated.
    for prefix in [
        "new RegExp(",
        "RegExp(",
        "re.compile(",
        "Pattern.compile(",
        "new Regex(",
    ] {
        if let Some(body) = raw.strip_prefix(prefix) {
            let body = body
                .strip_suffix(')')
                .context("expected a regular expression")?;
            let comma = delimiter(body, ',');
            let value = body[..comma].trim();
            let pattern =
                if let Some(val) = value.strip_prefix('r').filter(|_| prefix == "re.compile(") {
                    let q = val.chars().next().context("missing regular expression")?;
                    ensure!(matches!(q, '\'' | '"'), "invalid raw string");
                    val[1..]
                        .strip_suffix(q)
                        .context("unterminated raw string")?
                        .to_owned()
                } else {
                    literal(value)?
                };
            let mut flags = String::new();
            if let Some(options) = body.get(comma + 1..) {
                if matches!(prefix, "new RegExp(" | "RegExp(") {
                    flags = literal(options)?;
                    ensure!(
                        flags.bytes().all(|f| b"dgimsuvy".contains(&f)),
                        "invalid regular expression flags"
                    );
                } else {
                    for flag in options.split('|').map(str::trim) {
                        flags.push(match flag {
                            "re.I"
                            | "re.IGNORECASE"
                            | "Pattern.CASE_INSENSITIVE"
                            | "RegexOptions.IgnoreCase" => 'i',
                            "re.M"
                            | "re.MULTILINE"
                            | "Pattern.MULTILINE"
                            | "RegexOptions.Multiline" => 'm',
                            "re.S" | "re.DOTALL" | "Pattern.DOTALL" | "RegexOptions.Singleline" => {
                                's'
                            }
                            _ => bail!("unknown regular expression flag"),
                        })
                    }
                }
            }
            return Ok(json!({"regex":pattern,"flags":flags}));
        }
    }
    Ok(json!(literal(raw)?))
}

// Relative locators are evaluated below the current root. They cannot
// escape a filter by changing the document of the outer expression.
fn nested(input: &str, depth: usize) -> Result<Value> {
    let mut query = chain(input, depth + 1)?.context("expected a nested locator")?;
    ensure!(
        query["frames"].as_array().is_some_and(Vec::is_empty),
        "filters cannot enter another frame"
    );
    Ok(query["target"].take())
}

fn options(mut fields: &str, depth: usize) -> Result<Value> {
    fields = fields.trim();
    let mut out = json!({});
    // Java builders contain a sequence of setter calls. Python kwargs
    // and JavaScript/C# object literals are comma separated instead.
    let builder = fields.starts_with("new ");
    if builder {
        let (ty, tail) = fields.split_once("()").context("invalid locator builder")?;
        ensure!(
            ty.ends_with("Options")
                && ty[4..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.'),
            "invalid locator builder"
        );
        fields = tail.trim();
    } else {
        fields = fields.strip_prefix("new()").unwrap_or(fields).trim();
        if let Some(inner) = fields.strip_prefix('{') {
            fields = inner
                .strip_suffix('}')
                .context("invalid locator options")?
                .trim();
        }
    }
    while !fields.is_empty() {
        let (key, raw) = if builder {
            let (key, rest) = fields
                .strip_prefix(".set")
                .and_then(|v| v.split_once('('))
                .context("expected locator setter")?;
            let end = delimiter(rest, ')');
            fields = rest
                .get(end + 1..)
                .context("unclosed locator setter")?
                .trim();
            (key, &rest[..end])
        } else {
            let end = delimiter(fields, ',');
            let pair = fields[..end]
                .split_once([':', '='])
                .context("expected locator option")?;
            fields = fields.get(end + 1..).unwrap_or_default().trim();
            pair
        };
        let key = key
            .trim()
            .trim_matches(['\'', '"'])
            .replace('_', "")
            .to_ascii_lowercase();
        let key = match key.as_str() {
            "hastext" | "hastextregex" => "hasText",
            "hasnottext" | "hasnottextregex" => "hasNotText",
            "hasnot" => "hasNot",
            "includehidden" => "includeHidden",
            "nameregex" => "name",
            "descriptionregex" => "description",
            "has" | "name" | "exact" | "visible" | "checked" | "disabled" | "level"
            | "expanded" | "pressed" | "selected" | "description" | "busy" | "current" => &key,
            _ => bail!("unknown locator option"),
        };
        let raw = raw.trim();
        out[key] = match key {
            "has" | "hasNot" => nested(raw, depth)?,
            "hasText" | "hasNotText" | "name" | "description" => matcher(raw)?,
            "level" => json!(raw.parse::<u32>()?),
            "current" if raw.starts_with(['\'', '"']) => json!(literal(raw)?),
            _ => match raw {
                "True" | "true" => json!(true),
                "False" | "false" => json!(false),
                _ => bail!("expected a boolean locator option"),
            },
        };
    }
    Ok(out)
}

pub(in crate::browser) fn parse_locator(input: &str) -> Result<Option<Value>> {
    ensure!(input.len() <= 64 << 10, "locator too large");
    chain(input, 0)
}

fn chain(input: &str, depth: usize) -> Result<Option<Value>> {
    ensure!(depth <= 16, "nested locator too deep");
    let mut s = input.trim();
    s = s
        .strip_prefix("page.")
        .or_else(|| s.strip_prefix("Page."))
        .unwrap_or(s);
    let mut frames = vec![];
    let mut steps = vec![];
    let mut enter = false;
    while !s.is_empty() {
        // Python and C# expose first/last and contentFrame as properties.
        let (method, args, tail) = match s.find(['(', '.']) {
            Some(i) if s.as_bytes()[i] == b'(' => {
                let rest = &s[i + 1..];
                let end = delimiter(rest, ')');
                (&s[..i], rest[..end].trim(), rest.get(end + 1..))
            }
            at => {
                if steps.is_empty() {
                    return Ok(None);
                }
                let n = at.unwrap_or(s.len());
                let prop = &s[..n];
                ensure!(
                    matches!(
                        prop,
                        "first"
                            | "First"
                            | "last"
                            | "Last"
                            | "content_frame"
                            | "ContentFrame"
                            | "owner"
                            | "Owner"
                    ),
                    "invalid locator property"
                );
                (prop, "", Some(&s[n..]))
            }
        };
        let name = method.trim().replace('_', "").to_ascii_lowercase();
        let by = match name.as_str() {
            "locator" | "framelocator" => "css",
            "getbyrole" => "role",
            "getbytext" => "text",
            "getbytestid" => "testId",
            "getbyref" => "ref",
            "getbylabel" => "label",
            "getbytitle" => "title",
            "getbyalttext" => "altText",
            "getbyplaceholder" => "placeholder",
            "nth" | "first" | "last" => "nth",
            "contentframe" => "frame",
            "filter" | "visible" | "and" | "or" | "within" | "describe" | "owner" => name.as_str(),
            _ if steps.is_empty() => return Ok(None),
            _ => bail!("unknown locator method"),
        };
        ensure!(
            frames.len() < 32 && steps.len() < 128,
            "too many locator steps"
        );
        s = tail.context("unclosed locator expression")?.trim_start();
        if depth == 0 && s.starts_with(">>") {
            // A mixed selector chain belongs to the selector grammar.
            return Ok(None);
        }
        if !s.is_empty() {
            s = s
                .strip_prefix('.')
                .context("invalid locator chain")?
                .trim_start();
            ensure!(!s.is_empty(), "unfinished locator chain");
        }
        match by {
            "frame" | "owner" => {
                ensure!(
                    !steps.is_empty() && args.is_empty() && enter == (by == "owner"),
                    "expected a frame locator"
                );
                enter = by == "frame";
                continue;
            }
            "describe" => {
                ensure!(!steps.is_empty(), "missing locator before describe");
                literal(args)?;
                continue;
            }
            "nth" => {
                ensure!(!steps.is_empty(), "missing locator before index");
                let index = match name.as_str() {
                    "first" if args.is_empty() => 0,
                    "last" if args.is_empty() => -1,
                    "nth" => args.parse::<i32>()?,
                    _ => bail!("unexpected locator index"),
                };
                steps.push(json!({"by":"nth","value":index}));
                continue;
            }
            _ => {}
        }
        if enter {
            frames.push(std::mem::take(&mut steps));
            enter = false
        }
        let comma = delimiter(args, ',');
        let arg = args[..comma].trim();
        let fields = args.get(comma + 1..).unwrap_or_default();
        match by {
            "visible" => {
                ensure!(
                    !steps.is_empty() && args.is_empty(),
                    "expected locator.visible()"
                );
                steps.push(json!({"by":"filter","value":{"visible":true}}));
            }
            "within" => {
                // child.within(parent) reverses the displayed order.
                // Keep the child's positional steps relative to each parent.
                ensure!(!steps.is_empty(), "missing locator before within");
                let child = std::mem::take(&mut steps);
                steps = serde_json::from_value(nested(args, depth)?)?;
                steps.push(json!({"by":"within","value":child}));
            }
            "filter" | "or" | "and" => {
                ensure!(
                    !steps.is_empty(),
                    "expected a locator before a filter or combinator"
                );
                let value = if by == "filter" {
                    options(args, depth)?
                } else {
                    nested(args, depth)?
                };
                steps.push(json!({"by":by,"value":value}));
            }
            "css" => {
                if arg.starts_with(['\'', '"']) {
                    steps.extend(selector::read_steps(&literal(arg)?)?);
                } else {
                    ensure!(
                        !steps.is_empty() && name == "locator",
                        "expected a string selector"
                    );
                    steps.push(json!({"by":"within","value":nested(arg,depth)?}));
                }
                if !fields.trim().is_empty() {
                    steps.push(json!({"by":"filter","value":options(fields,depth)?}));
                }
                enter = name == "framelocator";
            }
            _ => {
                let value =
                    if let Some(role) = arg.strip_prefix("AriaRole.").filter(|_| by == "role") {
                        json!(role.to_ascii_lowercase())
                    } else {
                        matcher(arg)?
                    };
                ensure!(
                    value.is_string() || !matches!(by, "role" | "ref"),
                    "expected a literal role or reference"
                );
                steps.push(json!({"by":by,"value":value,"options":options(fields,depth)?}));
            }
        }
        ensure!(steps.len() <= 128, "too many locator steps");
    }
    if steps.is_empty() {
        return Ok(None);
    }
    ensure!(!enter, "expected a locator within the frame");
    Ok(Some(json!({"frames":frames,"target":steps})))
}

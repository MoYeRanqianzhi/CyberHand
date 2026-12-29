//! Convert Playwright's locator wire syntax into the same structured
//! steps as the local API. Quoted text and nested selectors are values,
//! including when a user searches for the separator itself.
use crate::browser::Locator;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

// The context supplies factories, while the page supplies only the
// nodes being queried. Do not evaluate a selector body as a factory.
fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn validate(engines: &[Value], extra: Option<&Value>) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    let mut bytes = 0;
    for item in engines.iter().chain(extra) {
        let name = item["name"].as_str().context("expected selector name")?;
        ensure!(
            identifier(name)
                && !matches!(
                    name,
                    "css"
                        | "text"
                        | "xpath"
                        | "role"
                        | "id"
                        | "data-testid"
                        | "data-test-id"
                        | "data-test"
                        | "nth"
                        | "visible"
                        | "_react"
                        | "_vue"
                        | "aria-ref"
                        | "aria-template"
                        | "zs"
                ),
            "invalid or reserved selector engine"
        );
        ensure!(names.insert(name), "selector engine already registered");
        let source = item["source"]
            .as_str()
            .context("expected selector source")?;
        ensure!(
            !source.trim().is_empty() && item.get("contentScript").is_none_or(Value::is_boolean),
            "invalid selector source"
        );
        bytes += source.len();
        ensure!(
            names.len() <= 128 && bytes <= 4 << 20,
            "too many selector engines or too much code"
        );
    }
    Ok(())
}

// Only retain factories referenced by this operation. Nested has,
// frame selectors, drag destinations and masks run in the same scope.
pub(super) fn attach(options: &Value, out: &mut Value) -> Result<()> {
    let Some(engines) = options["selectorEngines"]
        .as_array()
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    let mut used = serde_json::Map::new();
    let mut todo = vec![
        &out["target"],
        &out["to"],
        &out["frames"],
        &out["toFrames"],
        &out["mask"],
    ];
    while let Some(v) = todo.pop() {
        if let Some(path) = v.as_array() {
            todo.extend(path);
        } else if v["by"] == "custom" {
            let name = v["engine"].as_str().context("expected selector engine")?;
            if !used.contains_key(name) {
                let item = engines
                    .iter()
                    .find(|e| e["name"] == name)
                    .context("unregistered selector engine")?;
                used.insert(
                    name.into(),
                    json!({"code":item["source"],"contentScript":item["contentScript"]==true}),
                );
            }
        } else if let Some(map) = v.as_object() {
            for key in ["target", "frames", "value", "has", "hasNot"] {
                if let Some(child) = map.get(key) {
                    todo.push(child)
                }
            }
        }
    }
    if !used.is_empty() {
        out["_selectorEngines"] = Value::Object(used)
    }
    Ok(())
}

fn boundary(input: &str, delimiter: &str) -> usize {
    // In an unquoted text body a quote is data, for example the
    // apostrophe in "text=What's new >> button".
    let literal = delimiter == ">>"
        && input.split_once('=').is_some_and(|(engine, body)| {
            matches!(engine.trim().trim_start_matches('*'), "text" | "text:light")
                && !body.trim_start().starts_with(['"', '\'', '\u{60}', '/'])
        });
    let mut quoted = None;
    let mut escape = false;
    let mut previous = None;
    let mut class = false;
    for (i, c) in input.char_indices() {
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
        } else if !literal && matches!(c, '"' | '\'' | '\u{60}')
            || !literal && c == '/' && previous == Some('=') && !input[i..].starts_with("//")
        {
            quoted = Some(c)
        } else if input[i..].starts_with(delimiter) {
            return i;
        }
        if !c.is_whitespace() {
            previous = Some(c)
        }
    }
    input.len()
}

pub(super) fn matcher(raw: &str) -> Result<(Value, bool)> {
    if let Some(body) = raw.strip_prefix('/')
        && let Some((regex, flags)) = body.rsplit_once('/')
    {
        ensure!(
            flags.bytes().all(|c| b"dgimsuvy".contains(&c)),
            "invalid selector regex flags"
        );
        return Ok((json!({"regex":regex,"flags":flags}), false));
    }
    if raw.starts_with('"') {
        let body = raw
            .strip_suffix('s')
            .or_else(|| raw.strip_suffix('i'))
            .unwrap_or(raw);
        return Ok((
            json!(serde_json::from_str::<String>(body)?),
            !raw.ends_with('i'),
        ));
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Ok((json!(raw[1..raw.len() - 1].replace("\\'", "'")), true));
    }
    Ok((json!(raw), false))
}

fn quoted_text(s: &str) -> bool {
    s.len() >= 2 && s.starts_with(['"', '\'']) && s.as_bytes().first() == s.as_bytes().last()
}

// Legacy quoted selectors match a direct run of text. Backslashes
// quote the following character, without JSON or JavaScript escapes.
fn legacy_text(body: &str, light: bool) -> Result<Value> {
    let immediate = quoted_text(body);
    let value = if immediate {
        let mut chars = body[1..body.len() - 1].chars();
        let mut text = String::new();
        while let Some(c) = chars.next() {
            text.push(if c == '\\' {
                chars.next().unwrap_or(c)
            } else {
                c
            });
        }
        json!(text)
    } else if body.starts_with('/') {
        matcher(body)?.0
    } else {
        json!(body)
    };
    let mut step = json!({"by":"text","value":value});
    if immediate {
        step["options"] = json!({"exact":true,"immediate":true});
    }
    if light {
        step["options"]["light"] = json!(true);
    }
    Ok(step)
}

// A role string quotes the next character with a backslash. This is
// different from JSON (for example, the two characters \n name an n).
// Read the case suffix independently for the name and description.
fn role_value(raw: &str) -> Result<(String, bool)> {
    let raw = raw.trim();
    if !raw.starts_with(['"', '\'']) {
        ensure!(
            !raw.is_empty()
                && raw
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+')),
            "invalid unquoted role attribute"
        );
        return Ok((raw.to_owned(), true));
    }
    let mut chars = raw.chars();
    let quote = chars.next().unwrap();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == quote {
            return match chars.as_str().trim() {
                "" | "s" | "S" => Ok((out, true)),
                "i" | "I" => Ok((out, false)),
                _ => bail!("invalid role attribute suffix"),
            };
        }
        out.push(if c == '\\' {
            chars.next().context("unterminated role escape")?
        } else {
            c
        });
    }
    bail!("unterminated role attribute string")
}

fn role(s: &str, internal: bool) -> Result<Value> {
    let (role, mut rest) = s.split_at(s.find('[').unwrap_or(s.len()));
    let role = role.trim().to_ascii_lowercase();
    ensure!(identifier(&role), "invalid role");
    let mut options = json!({});
    let mut modes = serde_json::Map::new();
    while !rest.is_empty() {
        rest = rest.strip_prefix('[').context("invalid role attribute")?;
        let end = boundary(rest, "]");
        let field = rest[..end].trim();
        rest = rest
            .get(end + 1..)
            .context("unterminated role attribute")?
            .trim_start();
        let (key, raw) = field.split_once('=').unwrap_or((field, "true"));
        let key = key.trim_end();
        let raw = raw.trim();
        let name = key.strip_suffix(['*', '^', '$', '~', '|']).unwrap_or(key);
        let op = if name == key {
            "="
        } else {
            ensure!(
                field.as_bytes().get(key.len()) == Some(&b'='),
                "expected role comparison"
            );
            &field[name.len()..name.len() + 2]
        };
        let name = name.trim();
        ensure!(
            op == "=" || matches!(name, "name" | "description"),
            "invalid comparison for {name}"
        );
        match name {
            "name" | "description" => {
                ensure!(
                    !matches!(raw, "true" | "false"),
                    "expected a string or regular expression for {name}"
                );
                if raw.starts_with('/') {
                    ensure!(op == "=", "regular expression requires equality");
                    let (regex, _) = matcher(raw)?;
                    ensure!(regex.is_object(), "invalid role regular expression");
                    options[name] = regex;
                    modes.remove(name);
                } else {
                    let (value, sensitive) = role_value(raw)?;
                    // Only the internal getByRole grammar interprets
                    // case-insensitive equality as a substring search.
                    let op = if internal && op == "=" && !sensitive {
                        "*="
                    } else {
                        op
                    };
                    options[name] = json!(value);
                    modes.insert(name.to_owned(), json!({"op":op,"caseSensitive":sensitive}));
                }
            }
            "level" => {
                let (value, _) = role_value(raw)?;
                let level = value.parse::<f64>()?;
                ensure!(level.is_finite(), "invalid role level");
                options[name] = value
                    .parse::<u32>()
                    .map_or_else(|_| json!(level), |n| json!(n));
            }
            "checked" | "pressed" if role_value(raw)?.0 == "mixed" => {
                options[name] = json!("mixed")
            }
            "checked" | "selected" | "pressed" | "disabled" | "expanded" | "include-hidden"
            | "busy" | "current" => {
                options[if name == "include-hidden" {
                    "includeHidden"
                } else {
                    name
                }] = json!(raw.parse::<bool>()?);
            }
            _ => bail!("unsupported role attribute {name}"),
        }
    }
    // Prefer ordinary getByRole steps when a single exact flag can
    // represent both fields. Preserve other comparisons as data so a
    // relay can encode them without trusting source text from the peer.
    let mut step = json!({"by":"role","value":role});
    if !modes.is_empty() {
        if modes
            .values()
            .all(|m| m["op"] == "=" && m["caseSensitive"] == true)
        {
            options["exact"] = json!(true);
        } else if !modes
            .values()
            .all(|m| m["op"] == "*=" && m["caseSensitive"] == false)
        {
            options["match"] = Value::Object(modes);
            let engine = if internal { "internal:role" } else { "role" };
            step["display"] = json!(format!("{engine}={s}"));
        }
    }
    step["options"] = options;
    Ok(step)
}

pub(super) fn apply(command: &mut Value, selector: &str, first: bool) -> Result<()> {
    // Large opaque inputs are useful for custom engines. Only admit
    // a single JSON argument there. The ordinary selector grammar
    // keeps its smaller limit, including all nested expressions.
    let (frames, mut steps) = if selector.len() <= 64 << 10 {
        parse(selector, 0)?
    } else {
        let (engine, body) = selector.split_once('=').context("selector too large")?;
        ensure!(
            body.len() <= (4 << 20) + 128
                && identifier(engine)
                && body.starts_with('[')
                && serde_json::from_str::<serde::de::IgnoredAny>(body).is_ok(),
            "selector too large"
        );
        (
            vec![],
            vec![json!({"by":"custom","engine":engine,"value":body})],
        )
    };
    if let Some(existing) = command.get("target").and_then(Value::as_array) {
        ensure!(
            frames.is_empty(),
            "cannot enter a frame from an element query"
        );
        steps.splice(..0, existing.iter().cloned());
    }
    if first {
        steps.push(json!({"by":"nth","value":0}))
    }
    command["target"] = json!(steps);
    if !frames.is_empty() {
        command["frames"] = json!(frames)
    }
    Ok(())
}

// A Locator has one document scope. Frame hops use explicit owners
// so that filters and nested selectors cannot change that scope.
pub(in crate::browser) fn read_steps(input: &str) -> Result<Vec<Value>> {
    ensure!(input.len() <= 64 << 10, "selector too large");
    let (frames, steps) = parse(input, 0)?;
    ensure!(
        frames.is_empty(),
        "enter frames with frameLocator or contentFrame"
    );
    Ok(steps)
}

// Only return selector steps to the interpreter. In particular, a
// peer cannot use its optional locatorCode to inject script source.
pub(in crate::browser) fn read_portable(selector: &str) -> Result<Value> {
    ensure!(selector.len() <= 64 << 10, "generated selector too large");
    let (frames, target) = parse(selector, 0)?;
    Ok(json!({"frames":frames,"target":target}))
}

fn parse(mut input: &str, depth: usize) -> Result<(Vec<Value>, Vec<Value>)> {
    ensure!(depth <= 16, "nested selector too deep");
    let mut frames = vec![];
    let mut steps = vec![];
    let mut capture = None;
    while !input.is_empty() {
        let end = boundary(input, ">>");
        let part = input[..end].trim();
        input = input.get(end + 2..).unwrap_or_default().trim();
        ensure!(
            steps.len() < 128 && frames.len() < 32,
            "too many locator steps"
        );
        // Only an explicit engine prefix may select an intermediate
        // match. A leading CSS universal selector remains ordinary CSS.
        let part = if let Some(candidate) = part.strip_prefix('*')
            && candidate
                .split_once('=')
                .is_some_and(|(name, _)| identifier(name))
        {
            ensure!(capture.is_none(), "choose one selector to capture");
            capture = Some(steps.len() + 1);
            candidate
        } else {
            part
        };
        let (engine, body) = part
            .split_once('=')
            .map_or(("", part), |(k, v)| (k.trim(), v));
        let (engine, body) = if quoted_text(part) {
            ("text", part)
        } else {
            (engine, body)
        };
        let step = match engine {
            "internal:control" => {
                ensure!(
                    body == "enter-frame" && !steps.is_empty() && capture.is_none(),
                    "invalid frame entry"
                );
                frames.push(Value::Array(std::mem::take(&mut steps)));
                continue;
            }
            "internal:describe" => continue,
            "nth" => json!({"by":"nth","value":body.parse::<i32>()?}),
            "visible" => json!({"by":"filter","value":{"visible":body.parse::<bool>()?}}),
            "aria-template" => {
                let tree = serde_json::from_str(body).context("expected ARIA template JSON")?;
                json!(Locator::aria_template(tree)?)[0].take()
            }
            "internal:role" | "role" => role(body, engine == "internal:role")?,
            "text" | "text:light" => legacy_text(body, engine.ends_with(":light"))?,
            "xpath" | "xpath:light" => json!({"by":"xpath","value":body}),
            "internal:text" | "internal:label" => {
                let (value, exact) = matcher(body)?;
                json!({"by":if engine=="internal:label"{"label"}else{"text"},"value":value,"options":{"exact":exact}})
            }
            "internal:attr" | "internal:testid" => {
                let (key, raw) = body
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .and_then(|s| s.split_once('='))
                    .context("expected attribute selector")?;
                let (value, exact) = matcher(raw)?;
                let key = if key.starts_with('"') {
                    serde_json::from_str::<String>(key)?
                } else {
                    key.to_owned()
                };
                let by = if engine == "internal:testid" {
                    "testId"
                } else {
                    match key.as_str() {
                        "alt" => "altText",
                        "title" => "title",
                        "placeholder" => "placeholder",
                        _ => bail!("invalid text attribute"),
                    }
                };
                json!({"by":by,"value":value,"options":{"attribute":key,"exact":exact}})
            }
            "internal:has-text" | "internal:has-not-text" => {
                let field = if engine == "internal:has-text" {
                    "hasText"
                } else {
                    "hasNotText"
                };
                json!({"by":"filter","value":{(field):matcher(body)?.0}})
            }
            "internal:and" | "internal:or" | "internal:chain" | "internal:has"
            | "internal:has-not" => {
                let (nested, value) = parse(&serde_json::from_str::<String>(body)?, depth + 1)?;
                ensure!(nested.is_empty(), "filters cannot enter another frame");
                match engine {
                    "internal:has" | "internal:has-not" => {
                        json!({"by":"filter","value":{(if engine=="internal:has"{"has"}else{"hasNot"}):value}})
                    }
                    "internal:chain" => json!({"by":"within","value":value}),
                    _ => json!({"by":&engine["internal:".len()..],"value":value}),
                }
            }
            "css" => json!({"by":"css","value":body}),
            "id" | "data-test" | "data-test-id" | "data-testid" | "id:light"
            | "data-test:light" | "data-test-id:light" | "data-testid:light" => {
                let key = engine.trim_end_matches(":light");
                json!({"by":"testId","value":body,"options":{"attribute":key,"exact":true,"light":key!=engine}})
            }
            "css:light" => json!({"by":"css","value":body,"options":{"light":true}}),
            name if identifier(name) && name != "aria-ref" => {
                json!({"by":"custom","engine":name,"value":body})
            }
            _ => {
                ensure!(
                    !part.starts_with("internal:"),
                    "unknown internal selector engine"
                );
                let data = json!(Locator::short(part)?);
                steps.extend(data.as_array().unwrap().iter().cloned());
                continue;
            }
        };
        steps.push(step);
    }
    ensure!(!steps.is_empty(), "empty selector");
    ensure!(
        capture.is_none() || !steps.iter().any(|s| s["by"] == "nth"),
        "cannot combine nth with an intermediate selector capture"
    );
    if let Some(at) = capture.filter(|&at| at < steps.len()) {
        let suffix = steps.split_off(at);
        steps.push(json!({"by":"filter","value":{"has":suffix}}));
    }
    Ok((frames, steps))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_and_nested_selectors_keep_delimiters() -> Result<()> {
        let (frames, steps) = parse(
            r#"iframe >> internal:control=enter-frame >> internal:role=button[name="a >> b]"i][pressed=true] >> internal:has="internal:text=\"a >> b\"s" >> nth=1"#,
            0,
        )?;
        assert_eq!(frames.len(), 1);
        assert_eq!(steps[0]["options"]["name"], "a >> b]");
        assert_eq!(steps[1]["value"]["has"][0]["value"], "a >> b");
        assert_eq!(steps[2]["value"], 1);
        Ok(())
    }
}

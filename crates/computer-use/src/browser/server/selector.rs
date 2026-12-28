//! Convert Playwright's locator wire syntax into the same structured
//! steps as the local API. Quoted text and nested selectors are values,
//! including when a user searches for the separator itself.
use crate::browser::Locator;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn boundary(input: &str, delimiter: &str) -> usize {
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
        } else if matches!(c, '"' | '\'' | '\u{60}')
            || c == '/' && previous == Some('=') && !input[i..].starts_with("//")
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

fn matcher(raw: &str) -> Result<(Value, bool)> {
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

fn role(s: &str) -> Result<Value> {
    let (role, mut rest) = s.split_at(s.find('[').unwrap_or(s.len()));
    let mut options = json!({});
    while !rest.is_empty() {
        rest = rest.strip_prefix('[').context("invalid role attribute")?;
        let end = boundary(rest, "]");
        let (name, val) = rest[..end]
            .split_once('=')
            .unwrap_or((&rest[..end], "true"));
        rest = rest.get(end + 1..).context("unterminated role attribute")?;
        match name {
            "name" | "description" => {
                let (value, exact) = matcher(val)?;
                options[name] = value;
                options["exact"] = json!(exact);
            }
            "level" => options["level"] = json!(val.parse::<u32>()?),
            "checked" | "selected" | "pressed" | "disabled" | "expanded" | "include-hidden"
            | "busy" | "current" => {
                options[if name == "include-hidden" {
                    "includeHidden"
                } else {
                    name
                }] = json!(val.parse::<bool>()?);
            }
            _ => bail!("unsupported role attribute {name}"),
        }
    }
    Ok(json!({"by":"role","value":role,"options":options}))
}

pub(super) fn apply(command: &mut Value, selector: &str, first: bool) -> Result<()> {
    ensure!(selector.len() <= 64 << 10, "selector too large");
    let (frames, mut steps) = parse(selector, 0)?;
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

fn parse(mut input: &str, depth: usize) -> Result<(Vec<Value>, Vec<Value>)> {
    ensure!(depth <= 16, "nested selector too deep");
    let mut frames = vec![];
    let mut steps = vec![];
    while !input.is_empty() {
        let end = boundary(input, ">>");
        let part = input[..end].trim();
        input = input.get(end + 2..).unwrap_or_default().trim();
        ensure!(
            steps.len() < 128 && frames.len() < 32,
            "too many locator steps"
        );
        let (engine, body) = part.split_once('=').unwrap_or(("", part));
        let step = match engine {
            "internal:control" => {
                ensure!(
                    body == "enter-frame" && !steps.is_empty(),
                    "invalid frame entry"
                );
                frames.push(Value::Array(std::mem::take(&mut steps)));
                continue;
            }
            "internal:describe" => continue,
            "nth" => json!({"by":"nth","value":body.parse::<i32>()?}),
            "visible" => json!({"by":"filter","value":{"visible":body.parse::<bool>()?}}),
            "internal:role" | "role" => role(body)?,
            "internal:text" | "text" | "internal:label" => {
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
                let by = if engine == "internal:testid" {
                    "testId"
                } else {
                    match key {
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
            _ => {
                ensure!(
                    !part.starts_with("internal:"),
                    "unknown internal selector engine"
                );
                let data = json!(Locator::parse(part)?);
                steps.extend(data.as_array().unwrap().iter().cloned());
                continue;
            }
        };
        steps.push(step);
    }
    ensure!(!steps.is_empty(), "empty selector");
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

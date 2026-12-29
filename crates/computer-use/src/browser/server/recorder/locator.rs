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

fn delimiter(s: &str, stop: char) -> usize {
    let mut quoted = None;
    let mut escape = false;
    let mut depth = 0;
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
            if c == q {
                quoted = None
            }
        } else if matches!(c, '\'' | '"') {
            quoted = Some(c)
        } else if c == stop && depth == 0 {
            return i;
        } else if c == '(' {
            depth += 1
        } else if c == ')' {
            depth -= 1
        }
    }
    s.len()
}

pub(in crate::browser::server) fn parse_locator(input: &str) -> Result<Option<Value>> {
    ensure!(input.len() <= 64 << 10, "locator too large");
    let mut s = input.trim().strip_prefix("page.").unwrap_or(input.trim());
    let mut frames = vec![];
    let mut steps = vec![];
    let mut enter = false;
    while !s.is_empty() {
        let Some((method, rest)) = s.split_once('(') else {
            if steps.is_empty() {
                return Ok(None);
            }
            bail!("invalid locator chain")
        };
        let name = method.trim().replace('_', "").to_ascii_lowercase();
        let by = match name.as_str() {
            "locator" | "framelocator" => "css",
            "getbyrole" => "role",
            "getbytext" => "text",
            "getbytestid" => "testId",
            "getbylabel" => "label",
            "getbytitle" => "title",
            "getbyalttext" => "altText",
            "getbyplaceholder" => "placeholder",
            "nth" | "first" | "last" => "nth",
            "contentframe" => "frame",
            "filter" => "filter",
            _ if steps.is_empty() => return Ok(None),
            _ => bail!("unknown locator method"),
        };
        ensure!(
            frames.len() < 32 && steps.len() < 128,
            "too many locator steps"
        );
        let close = delimiter(rest, ')');
        let args = rest[..close].trim();
        s = rest
            .get(close + 1..)
            .context("unclosed locator expression")?
            .trim_start();
        if !s.is_empty() {
            s = s
                .strip_prefix('.')
                .context("invalid locator chain")?
                .trim_start()
        }
        if by == "frame" {
            ensure!(
                !steps.is_empty() && args.is_empty(),
                "expected a frame locator"
            );
            enter = true;
            continue;
        }
        if by == "nth" {
            let index = match name.as_str() {
                "first" => 0,
                "last" => -1,
                _ => args.parse::<i32>()?,
            };
            steps.push(json!({"by":"nth","value":index}));
            continue;
        }
        if enter {
            frames.push(std::mem::take(&mut steps));
            enter = false
        }
        let comma = delimiter(args, ',');
        let arg = &args[..comma];
        let value = if by == "filter" {
            Value::Null
        } else if let Some(role) = arg.strip_prefix("AriaRole.") {
            json!(role.to_ascii_lowercase())
        } else {
            json!(literal(arg)?)
        };
        if by == "css" {
            steps.extend(selector::read_steps(value.as_str().unwrap())?);
            enter = name == "framelocator";
            continue;
        }
        let mut fields = if by == "filter" {
            args
        } else {
            args.get(comma + 1..).unwrap_or_default()
        }
        .trim();
        fields = fields
            .strip_prefix("new()")
            .unwrap_or(fields)
            .trim()
            .trim_matches(['{', '}'])
            .trim();
        let mut options = json!({});
        while !fields.is_empty() {
            let end = delimiter(fields, ',');
            let (key, raw) = fields[..end]
                .split_once([':', '='])
                .context("expected locator option")?;
            let key = key.trim().replace('_', "").to_ascii_lowercase();
            let key = match key.as_str() {
                "hastext" => "hasText",
                "hasnottext" => "hasNotText",
                "includehidden" => "includeHidden",
                "name" | "exact" | "visible" | "checked" | "disabled" | "level" | "expanded"
                | "pressed" | "selected" | "description" => &key,
                _ => bail!("unknown locator option"),
            };
            options[key] = match raw.trim() {
                "True" | "true" => json!(true),
                "False" | "false" => json!(false),
                n if key == "level" => json!(n.parse::<u32>()?),
                s => json!(literal(s)?),
            };
            fields = fields.get(end + 1..).unwrap_or_default().trim();
        }
        steps.push(if by == "filter" {
            json!({"by":by,"value":options})
        } else {
            json!({"by":by,"value":value,"options":options})
        });
    }
    ensure!(!steps.is_empty(), "empty locator");
    Ok(Some(json!({"frames":frames,"target":steps})))
}

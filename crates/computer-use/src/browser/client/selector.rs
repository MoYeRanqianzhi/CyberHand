//! Serialize structured locators into the channel's selector grammar.
//! Text, attribute values and nested paths each have different quoting
//! boundaries. A quoted ">>" must never introduce a new selector step.
use crate::browser::{Locator, actions::text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn matcher(value: &Value, exact: bool) -> Result<String> {
    if let Some(regex) = value["regex"].as_str() {
        let flags = value["flags"].as_str().unwrap_or_default();
        ensure!(
            flags.bytes().all(|b| b"dgimsuvy".contains(&b)),
            "invalid selector regexp flags"
        );
        return Ok(format!("/{regex}/{flags}"));
    }
    ensure!(value.is_string(), "expected selector text");
    Ok(format!("{value}{}", if exact { "s" } else { "i" }))
}
pub(super) fn format(target: &Locator) -> Result<String> {
    path(&json!(target), 0)
}
pub(super) fn path(steps: &Value, depth: usize) -> Result<String> {
    ensure!(depth <= 16, "nested locator too deep");
    let steps = if steps.is_array() {
        std::borrow::Cow::Borrowed(steps)
    } else {
        std::borrow::Cow::Owned(json!(Locator::from_value(steps)?))
    };
    let steps = steps.as_array().context("expected locator steps")?;
    ensure!(steps.len() <= 128, "too many locator steps");
    let mut parts = Vec::new();
    for step in steps {
        let by = text(step, "by")?;
        let value = &step["value"];
        let opts = &step["options"];
        let exact = opts["exact"] == true;
        let part = match by {
            "css" | "xpath" => format!("{by}={}", text(step, "value")?),
            "ref" => format!("aria-ref={}", text(step, "value")?),
            "custom" => format!("{}={}", text(step, "engine")?, text(step, "value")?),
            "nth" => format!("nth={}", value.as_i64().context("expected locator index")?),
            "label" | "text" => format!("internal:{by}={}", matcher(value, exact)?),
            "title" | "altText" | "placeholder" | "testId" => {
                let key = match by {
                    "testId" => opts["attribute"].as_str().unwrap_or("data-testid"),
                    "altText" => "alt",
                    other => other,
                };
                ensure!(
                    !key.is_empty()
                        && !key.contains(['[', ']', '"', '\'', '=', ' ', '\\', '>', '<']),
                    "invalid selector attribute"
                );
                let key = if key.contains(',') {
                    json!(key).to_string()
                } else {
                    key.to_owned()
                };
                let kind = if by == "testId" { "testid" } else { "attr" };
                format!(
                    "internal:{kind}=[{key}={}]",
                    matcher(value, by == "testId" || exact)?
                )
            }
            "role" => {
                let role = text(step, "value")?;
                ensure!(
                    role.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    "invalid role"
                );
                let mut result = format!("internal:role={role}");
                for key in [
                    "name",
                    "description",
                    "level",
                    "checked",
                    "disabled",
                    "selected",
                    "expanded",
                    "includeHidden",
                    "pressed",
                ] {
                    if let Some(v) = opts.get(key) {
                        let field = if key == "includeHidden" {
                            "include-hidden"
                        } else {
                            key
                        };
                        let raw = match key {
                            "name" | "description" => matcher(v, exact)?,
                            "level" => v.as_u64().context("invalid heading level")?.to_string(),
                            "checked" | "pressed" if v == "mixed" => "mixed".into(),
                            _ => v.as_bool().context("invalid role option")?.to_string(),
                        };
                        result.push_str(&format!("[{field}={raw}]"));
                    }
                }
                result
            }
            "and" | "or" | "within" => {
                let op = if by == "within" { "chain" } else { by };
                format!("internal:{op}={}", json!(path(value, depth + 1)?))
            }
            "filter" => {
                for (key, op) in [
                    ("has", "has"),
                    ("hasNot", "has-not"),
                    ("hasText", "has-text"),
                    ("hasNotText", "has-not-text"),
                ] {
                    if let Some(v) = value.get(key) {
                        let arg = if key.ends_with("Text") {
                            matcher(v, false)?
                        } else {
                            json!(path(v, depth + 1)?).to_string()
                        };
                        parts.push(format!("internal:{op}={arg}"));
                    }
                }
                if let Some(v) = value["visible"].as_bool() {
                    parts.push(format!("visible={v}"))
                }
                continue;
            }
            _ => bail!("unsupported Playwright locator step {by}"),
        };
        parts.push(part);
    }
    let result = parts.join(" >> ");
    ensure!(
        !result.is_empty() && result.len() <= 64 << 10,
        "empty or excessive Playwright selector"
    );
    Ok(result)
}

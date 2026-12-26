//! Splice catalog edits into the document the user opened. Serializing a
//! resolved Model would lose comments, freeze inherited fields and omit its
//! private connection fields. Index only the changed containers, using the
//! JSON decoder for string escapes and nesting.
use anyhow::{Context, Result, ensure};
use serde::de::IgnoredAny;
use serde_json::{Deserializer, Value};
use zeroize::Zeroizing;

fn masked(text: &str) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(text.as_bytes().to_vec());
    if text.starts_with('\u{feff}') {
        bytes[..3].fill(b' ');
    }
    cyberhand_config::strip_jsonc(&mut bytes)?;
    Ok(bytes)
}

pub fn parse(text: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&masked(text)?)?)
}

fn skip(data: &[u8], from: usize) -> usize {
    from + data[from..]
        .iter()
        .take_while(|c| c.is_ascii_whitespace())
        .count()
}

fn end(data: &[u8], start: usize) -> Result<usize> {
    let mut decoder = Deserializer::from_slice(&data[start..]).into_iter::<IgnoredAny>();
    decoder.next().context("expected a JSON value")??;
    Ok(start + decoder.byte_offset())
}

pub fn edit(text: &str, next: &Value) -> Result<Zeroizing<String>> {
    let data = masked(text)?;
    let old: Value = serde_json::from_slice(&data)?;
    let start = skip(&data, 0);
    let stop = end(&data, start)?;
    let mut out = Zeroizing::new(text[..start].to_owned());
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    splice(
        &mut out,
        &text[start..stop],
        &data[start..stop],
        &old,
        next,
        newline,
        0,
    )?;
    out.push_str(&text[stop..]);
    // Compare values even for a successful parse. A duplicate key or
    // an array reordered in another editor must never target a neighbor.
    ensure!(&parse(&out)? == next, "catalog edit did not round-trip");
    Ok(out)
}

// Only the editor changes arrays. Model rows keep their ID on deletion,
// whereas inputs and effort levels are positional lists of strings.
fn splice(
    out: &mut String,
    text: &str,
    data: &[u8],
    old: &Value,
    next: &Value,
    newline: &str,
    depth: usize,
) -> Result<()> {
    if old == next {
        out.push_str(text);
        return Ok(());
    }
    let object = old.is_object() && next.is_object();
    if !object && !(old.is_array() && next.is_array()) {
        out.push_str(&serde_json::to_string(next)?);
        return Ok(());
    }

    let mut remaining = next
        .as_object()
        .map(|m| m.iter().collect::<std::collections::BTreeMap<_, _>>())
        .unwrap_or_default();
    let array = next.as_array().map_or(&[][..], Vec::as_slice);
    let mut consumed = 0;
    let mut i = 1;
    let mut count = 0;
    let mut kept = false;
    let pad = "  ".repeat(depth + 1);
    out.push(data[0] as char);
    while skip(data, i) < data.len() - 1 {
        let key_at = skip(data, i);
        let (value_at, before, after) = if object {
            let k_end = end(data, key_at)?;
            let key: String = serde_json::from_slice(&data[key_at..k_end])?;
            let value_at = skip(data, skip(data, k_end) + 1);
            (value_at, &old[&key], remaining.remove(&key))
        } else {
            let before = &old[count];
            let after = array.get(consumed).filter(|v| {
                old.as_array().unwrap().len() == array.len()
                    || !before.is_object()
                    || v["id"] == before["id"]
            });
            consumed += usize::from(after.is_some());
            (key_at, before, after)
        };
        let stop = end(data, value_at)?;
        let sep = skip(data, stop);
        let comma = data[sep] == b',';
        if let Some(after) = after {
            if kept {
                out.push(',');
            }
            out.push_str(&text[i..value_at]);
            splice(
                out,
                &text[value_at..stop],
                &data[value_at..stop],
                before,
                after,
                newline,
                depth + 1,
            )?;
            kept = true;
        } else {
            // A leading comment may describe the whole list. Keep it
            // even when the member that happened to follow it is removed.
            out.push_str(&text[i..key_at]);
        }
        count += 1;
        if !comma {
            i = stop;
            break;
        }
        out.push_str(&text[stop..sep]);
        i = sep + 1;
    }
    if object {
        ensure!(
            count == old.as_object().unwrap().len(),
            "duplicate field in settings"
        );
    }
    // Insert after the final existing value, before its trailing comments
    // and optional JSONC comma. New deployments are always appended.
    let mut added = false;
    for (key, value) in remaining
        .into_iter()
        .map(|(k, v)| (Some(k), v))
        .chain(array[consumed..].iter().map(|v| (None, v)))
    {
        if kept {
            out.push(',');
        }
        out.push_str(newline);
        out.push_str(&pad);
        if let Some(key) = key {
            out.push_str(&serde_json::to_string(key)?);
            out.push_str(": ");
        }
        let encoded = if value.is_object()
            || value
                .as_array()
                .is_some_and(|v| v.iter().any(Value::is_object))
        {
            serde_json::to_string_pretty(value)?
        } else {
            serde_json::to_string(value)?
        };
        out.push_str(&encoded.replace('\n', &format!("{newline}{pad}")));
        kept = true;
        added = true;
    }
    if added && i == text.len() - 1 {
        out.push_str(newline);
        out.push_str(&"  ".repeat(depth));
    }
    // clean() masks a final comma at the same offsets as whitespace.
    // A container that just lost its last entry must not become {,}.
    let tail = &text[i..];
    if kept {
        out.push_str(tail);
    } else {
        let mut rest = tail;
        while !rest.is_empty() {
            let n = if rest.starts_with("//") {
                rest.find(['\n', '\r']).unwrap_or(rest.len())
            } else if rest.starts_with("/*") {
                rest.find("*/").context("unfinished comment")? + 2
            } else {
                1
            };
            if !rest.starts_with(',') {
                out.push_str(&rest[..n]);
            }
            rest = &rest[n..];
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn opening_and_editing_reject_the_same_ambiguous_catalog() {
        let src = r#"{"providers":{"lab":{"base_url":"old", "base_\u0075rl":"new"}}}"#;
        assert!(parse(src).is_err());
        assert!(edit(src, &json!({"providers":{}})).is_err());
    }

    #[test]
    fn nested_changes_keep_bom_comments_escape_sequences_and_neighbor_models() -> Result<()> {
        let src = "\u{feff}{\r\n  // top\r\n  \"providers\": { \"lab\": {\"models\":[{\"id\":\"a\"}, /* keep */ {\"id\":\"b\", \"cost\": {\"input\":1, // price\r\n \"output\":2}}, {\"id\":\"c\\u002fd\"},],},},}\r\n";
        let mut v = parse(src)?;
        let models = v["providers"]["lab"]["models"].as_array_mut().unwrap();
        models.remove(0);
        models[0]["cost"]["output"] = json!(3);
        let next = edit(src, &v)?;
        assert!(next.starts_with("\u{feff}{\r\n  // top"));
        assert!(next.contains("/* keep */"));
        assert!(next.contains("// price\r\n \"output\":3"));
        assert!(next.contains(r#"{"id":"c\u002fd"}"#));
        v["providers"]["lab"]["models"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"e"}));
        assert!(edit(&next, &v)?.contains("\r\n        {"));
        Ok(())
    }

    #[test]
    fn insert_and_delete_at_every_position_in_strict_json_and_jsonc() -> Result<()> {
        for src in [
            r#"{"a":1,"b":2,"c":3}"#,
            r#"{/* a */"a":1,"b":2,"c":3, /* final, */}"#,
        ] {
            for mask in 0..8 {
                let mut v = json!({});
                for (i, key) in ["a", "b", "c"].iter().enumerate() {
                    if mask & (1 << i) != 0 {
                        v[key] = json!(i + 1);
                    }
                }
                let output = edit(src, &v)?;
                if src.contains('/') {
                    assert!(output.contains("/* final, */"));
                } else {
                    assert_eq!(serde_json::from_str::<Value>(&output)?, v);
                }
                v["d"] = json!({"x": [1,2]});
                edit(&output, &v)?;
            }
        }
        assert!(edit(r#"{"a":1,"a":2}"#, &json!({"a":3})).is_err());
        Ok(())
    }
}

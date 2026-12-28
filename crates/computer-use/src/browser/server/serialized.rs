//! Translate the channel's tagged values into the renderer value graph.
//! Identity is assigned before children, so a reference may point to an
//! ancestor. Handle indices have a separate namespace owned by the peer.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::HashMap;

// The browser's JSON-only APIs never receive a remote handle or a
// graph back-reference. Both sides of the channel share the same
// rejection rules and send strings and property names as data.
pub(in crate::browser) fn argument(v: &Value) -> Value {
    match v {
        Value::Array(a) => json!({"a":a.iter().map(argument).collect::<Vec<_>>()}),
        Value::Object(o) => {
            json!({"o":o.iter().map(|(k,v)|json!({"k":k,"v":argument(v)})).collect::<Vec<_>>()})
        }
        Value::Null => json!({"v":"null"}),
        Value::String(_) => json!({"s":v}),
        Value::Number(_) => json!({"n":v}),
        Value::Bool(_) => json!({"b":v}),
    }
}

pub(in crate::browser) fn plain(row: &Value) -> Result<Value> {
    let items = || row[1].as_array().context("expected serialized properties");
    Ok(match row[0].as_str().unwrap_or_default() {
        "value" | "date" | "url" | "bytes" => row[1].clone(),
        "undefined" => Value::Null,
        "object" => {
            let mut v = json!({});
            for entry in items()? {
                v[entry[0].as_str().context("invalid property")?] = plain(&entry[1])?
            }
            v
        }
        "list" => Value::Array(
            items()?
                .iter()
                .map(|pair| plain(&pair[1]))
                .collect::<Result<_>>()?,
        ),
        _ => bail!("expected a JSON-valued Playwright result"),
    })
}

pub(in crate::browser) fn decode(v: &Value, handles: usize) -> Result<Value> {
    read(v, handles, &mut HashMap::new(), &mut 0)
}

// A channel uses independent graph IDs for each binding argument.
// The interpreter reads a single list with one shared identity table.
pub(in crate::browser) fn arguments(values: &Value) -> Result<Value> {
    let mut next = 1;
    let mut args = Vec::new();
    for (i, v) in values
        .as_array()
        .context("invalid binding arguments")?
        .iter()
        .enumerate()
    {
        args.push(json!([
            i.to_string(),
            read(v, 0, &mut HashMap::new(), &mut next)?
        ]));
    }
    Ok(json!(["list", args]))
}

fn read(
    v: &Value,
    handles: usize,
    ids: &mut HashMap<u64, usize>,
    next: &mut usize,
) -> Result<Value> {
    if let Some(tag) = v["v"].as_str() {
        return Ok(match tag {
            "undefined" => json!(["undefined"]),
            "null" => json!(["value", null]),
            "NaN" | "Infinity" | "-Infinity" | "-0" => json!(["number", tag]),
            _ => bail!("invalid tagged number"),
        });
    }
    for (field, tag) in [
        ("s", "value"),
        ("b", "value"),
        ("n", "value"),
        ("d", "date"),
        ("u", "url"),
        ("bi", "big"),
        ("fn", "channelBinding"),
    ] {
        if let Some(x) = v.get(field) {
            ensure!(
                match field {
                    "b" => x.is_boolean(),
                    "n" => x.is_number(),
                    _ => x.is_string(),
                },
                "invalid serialized scalar"
            );
            return Ok(json!([tag, x]));
        }
    }
    if let Some(i) = v["ref"].as_u64() {
        return Ok(json!([
            "link",
            ids.get(&i).context("unknown value reference")?
        ]));
    }
    if let Some(i) = v["h"].as_u64() {
        ensure!(i < handles as u64, "invalid handle index");
        return Ok(json!(["ref", i]));
    }
    if let Some(e) = v.get("e") {
        return Ok(json!(["error", e["n"], e["m"], e["s"]]));
    }
    if let Some(r) = v.get("r") {
        return Ok(json!(["regexp", r["p"], r["f"]]));
    }
    if let Some(ta) = v.get("ta") {
        let kind = ta["k"].as_str().context("typed array kind")?;
        let width = match kind {
            "ui8" | "i8" | "ui8c" => 1,
            "ui16" | "i16" | "f16" => 2,
            "ui32" | "i32" | "f32" => 4,
            "bi64" | "bui64" | "f64" => 8,
            _ => bail!("invalid typed array"),
        };
        let bytes = STANDARD.decode(ta["b"].as_str().context("typed array data")?)?;
        ensure!(
            bytes.len() % width == 0 && bytes.len() <= 4 << 20,
            "invalid typed array length"
        );
        return Ok(json!(["bytes", bytes, kind]));
    }
    let array = v["a"].is_array();
    let entries = v[if array { "a" } else { "o" }]
        .as_array()
        .context("invalid serialized value")?;
    if let Some(id) = v["id"].as_u64() {
        ensure!(ids.insert(id, *next).is_none(), "duplicate value reference")
    }
    *next += 1;
    let mut rows = Vec::with_capacity(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        let (key, child) = if array {
            (i.to_string(), entry)
        } else {
            (
                entry["k"].as_str().context("property key")?.to_string(),
                &entry["v"],
            )
        };
        rows.push(json!([key, read(child, handles, ids, next)?]));
    }
    Ok(json!([if array { "list" } else { "object" }, rows]))
}

pub(in crate::browser) fn encode(row: &Value) -> Result<Value> {
    write(row, &mut 0)
}
fn write(row: &Value, next: &mut u64) -> Result<Value> {
    let v = &row[1];
    Ok(match row[0].as_str().context("invalid renderer value")? {
        "value" => match v {
            Value::Number(_) => json!({"n":v}),
            Value::Bool(_) => json!({"b":v}),
            Value::String(_) => json!({"s":v}),
            Value::Null => json!({"v":"null"}),
            _ => bail!("invalid renderer scalar"),
        },
        "undefined" => json!({"v":"undefined"}),
        "number" => json!({"v":v}),
        "link" => {
            json!({"ref":v.as_u64().context("invalid reference")?.checked_add(1).context("invalid reference")?})
        }
        "ref" => json!({"h":v}),
        "channelBinding" => json!({"fn":v}),
        "big" => json!({"bi":v}),
        "date" => json!({"d":v}),
        "url" => json!({"u":v}),
        "regexp" => json!({"r":{"p":v,"f":row[2]}}),
        "error" => json!({"e":{"n":v,"m":row[2],"s":row[3].as_str().unwrap_or_default()}}),
        // The channel has only a typed-array tag. Use its byte view
        // for ArrayBuffer while local scripts keep the buffer type.
        "bytes" | "buffer" => {
            let data: Vec<u8> = serde_json::from_value(v.clone())?;
            json!({"ta":{"b":STANDARD.encode(data),"k":row[2].as_str().unwrap_or("ui8")}})
        }
        "list" | "object" => {
            *next += 1;
            let id = *next;
            let list = row[0] == "list";
            let mut props = Vec::new();
            for pair in v.as_array().context("expected properties")? {
                let entry = write(&pair[1], next)?;
                props.push(if list {
                    entry
                } else {
                    json!({"k":pair[0],"v":entry})
                })
            }
            json!({"id":id,(if list{"a"}else{"o"}):props})
        }
        _ => bail!("unknown renderer value"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_values_preserve_graph_identity_and_types() -> Result<()> {
        let value = json!({"id":1,"o":[{"k":"root","v":{"ref":1}},{"k":"__proto__","v":{"id":2,"a":[{"v":"-0"},{"bi":"90123456789123456"},{"ta":{"k":"i16","b":"BAA="}},{"h":0}]}}]});
        assert_eq!(encode(&decode(&value, 1)?)?, value);
        assert!(decode(&value, 0).is_err());
        assert!(decode(&json!({"ref":42}), 0).is_err());
        Ok(())
    }
}

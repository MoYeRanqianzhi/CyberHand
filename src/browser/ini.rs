//! INI spelling of the same browser configuration accepted as JSONC.
//! Coerce according to the field's type. Values such as numeric user
//! agents, header values and form fixtures must remain literal strings.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) fn parse(bytes: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
    let mut file = json!({});
    let mut section = "";
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let number = index + 1;
        if let Some(header) = line.strip_prefix('[') {
            let (key, tail) = header.split_once(']').context("unterminated INI section")?;
            section = key.trim();
            ensure!(
                !section.is_empty()
                    && (tail.trim().is_empty() || tail.trim_start().starts_with([';', '#'])),
                "invalid INI section on line {number}"
            );
            continue;
        }
        let (key, raw) = line.split_once('=').unwrap_or((line, "true"));
        let key = key.trim();
        let path = if section.is_empty() {
            key.to_owned()
        } else {
            format!("{section}.{key}")
        };
        // An error can identify the line and field type, never its value.
        insert(&mut file, &path, raw.trim())
            .with_context(|| format!("invalid browser INI line {number}"))?;
    }
    Ok(file)
}

fn literal(raw: &str) -> Result<String> {
    if raw.starts_with('"') {
        let mut input = serde_json::Deserializer::from_str(raw).into_iter::<String>();
        let value = input.next().context("missing quoted value")??;
        let tail = raw[input.byte_offset()..].trim();
        ensure!(
            tail.is_empty() || tail.starts_with([';', '#']),
            "unexpected text after quoted value"
        );
        return Ok(value);
    }
    if let Some(quoted) = raw.strip_prefix('\'') {
        let (value, tail) = quoted.split_once('\'').context("missing closing quote")?;
        ensure!(
            tail.trim().is_empty() || tail.trim_start().starts_with([';', '#']),
            "unexpected text after quoted value"
        );
        return Ok(value.to_owned());
    }
    // Keep Windows paths intact. Only comment delimiters can be
    // escaped in an unquoted value.
    let mut value = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' | ';' => break,
            '\\' if matches!(chars.peek(), Some('#' | ';')) => value.push(chars.next().unwrap()),
            _ => value.push(c),
        }
    }
    value.truncate(value.trim_end().len());
    Ok(value)
}

fn insert(root: &mut Value, key: &str, raw: &str) -> Result<()> {
    let array = key.ends_with("[]");
    let key = key.strip_suffix("[]").unwrap_or(key);
    let mut slot = root;
    let mut parts = key.split('.').peekable();
    ensure!(
        key.len() <= 1024 && key.split('.').count() <= 16,
        "INI key exceeds the nesting limit"
    );
    // A dot in an HTTP field name or a fixture key is data. Preserve it
    // after the map name instead of creating another configuration level.
    while let Some(part) = parts.next() {
        let part = part.trim();
        ensure!(!part.is_empty(), "empty INI key component");
        let map = slot.as_object_mut().context("conflicting INI fields")?;
        if parts.peek().is_none() {
            slot = map.entry(part).or_insert(Value::Null);
            break;
        }
        slot = map.entry(part).or_insert_with(|| json!({}));
        if matches!(
            part,
            "secrets" | "cdpHeaders" | "remoteHeaders" | "extraHTTPHeaders" | "headers" | "env"
        ) {
            let name = parts.collect::<Vec<_>>().join(".");
            ensure!(!name.is_empty() && !array, "invalid map entry");
            let map = slot.as_object_mut().context("conflicting INI fields")?;
            map.insert(name, Value::String(literal(raw)?));
            return Ok(());
        }
    }
    let value = literal(raw)?;
    let field = key.rsplit('.').next().unwrap();
    if array
        || matches!(
            field,
            "initPage"
                | "initScript"
                | "args"
                | "permissions"
                | "capabilities"
                | "redactUrlParams"
                | "allowedHosts"
                | "allowedOrigins"
                | "blockedOrigins"
        )
    {
        if !array || slot.is_null() {
            *slot = json!([]);
        }
        let list = slot.as_array_mut().context("conflicting INI array")?;
        ensure!(list.len() < 4096, "too many entries in INI array");
        list.push(Value::String(value));
        return Ok(());
    }
    ensure!(
        !slot.is_object() && !slot.is_array(),
        "conflicting INI fields"
    );
    *slot = match field {
        "viewport" | "screen" | "saveVideo" => super::command::viewport_size(&value)?,
        "idle" | "action" | "settle" | "navigation" | "expect" | "timeout" | "cdpTimeout"
        | "port" | "outputMaxSize" => json!(value.parse::<u64>()?),
        "slowMo" | "deviceScaleFactor" | "longitude" | "latitude" | "accuracy" => {
            let n = value.parse::<f64>()?;
            ensure!(n.is_finite(), "expected a finite number");
            json!(n)
        }
        "bind" if matches!(value.as_str(), "true" | "false") => json!(value == "true"),
        "isolated"
        | "headless"
        | "allowFileNavigation"
        | "ignoreDefaultArgs"
        | "chromiumSandbox"
        | "handleSIGHUP"
        | "handleSIGINT"
        | "handleSIGTERM"
        | "acceptDownloads"
        | "bypassCSP"
        | "hasTouch"
        | "ignoreHTTPSErrors"
        | "isMobile"
        | "javaScriptEnabled"
        | "locateOnlyVisible"
        | "offline"
        | "strictSelectors"
        | "extension"
        | "tabGroup"
        | "resumeSession"
        | "background"
        | "closeTabsOnDisconnect"
        | "saveSession"
        | "sharedBrowserContext"
        | "showSensitiveHeaders"
        | "allowUnrestrictedFileAccess"
        | "ignoreRoots"
        | "boxes"
        | "webmcp"
        | "allowBrowserBinding" => match value.as_str() {
            "true" | "1" => json!(true),
            "false" | "0" => json!(false),
            _ => anyhow::bail!("expected a boolean"),
        },
        _ => Value::String(value),
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_literals_and_typed_nested_fields() -> Result<()> {
        let file = parse(
            br#"
            sessionName=0012
            secrets.test.id=001
            browser.contextOptions.extraHTTPHeaders.X.Test="023#45"
            [browser.launchOptions]
            executablePath=C:\path\to\browser
            headless=1
            [browser.contextOptions]
            viewport=720x440
            permissions[]=geolocation
            permissions[]=notifications
            userAgent='demo#1' ; comment
        "#,
        )?;
        let settings = &file["browser"]["contextOptions"];
        assert_eq!(file["sessionName"], "0012");
        assert_eq!(file["secrets"]["test.id"], "001");
        assert_eq!(
            file["browser"]["launchOptions"]["executablePath"],
            r"C:\path\to\browser"
        );
        assert_eq!(file["browser"]["launchOptions"]["headless"], true);
        assert_eq!(settings["extraHTTPHeaders"]["X.Test"], "023#45");
        assert_eq!(settings["viewport"]["width"], 720);
        assert_eq!(
            settings["permissions"],
            json!(["geolocation", "notifications"])
        );
        assert_eq!(settings["userAgent"], "demo#1");
        assert!(parse(b"browser=label\nbrowser.isolated=true").is_err());
        assert!(parse(b"browser.isolated=maybe").is_err());
        Ok(())
    }
}

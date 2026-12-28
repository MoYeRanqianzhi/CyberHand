//! Form aliases belong to the MCP host. Keep the table outside browser
//! defaults, script arguments and generated code. A page can still see
//! anything entered into its controls, including transformed copies.
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::Value;
use std::{borrow::Cow, collections::BTreeMap, io::Read, path::Path};

const MAX_FILE: usize = 64 << 10;
type Bindings = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct Inputs {
    values: Bindings,
    markers: Bindings,
    pattern: Option<Regex>,
}

// Read dotenv as data. Neither variable expansion nor mutation of the
// process environment is appropriate for a server with several peers.
// Report only the line number on an error, never the source line.
fn dotenv(text: &str) -> Result<Bindings> {
    let entry = Regex::new(
        r#"\A(?:export[ \t]+)?([\w.-]+)[ \t]*(?:=|:[ \t])[ \t]*(?:'((?:\\.|[^'\\])*)'|"((?:\\.|[^"\\])*)"|`((?:\\.|[^`\\])*)`|([^"'`#\n \t][^#\n]*)?)[ \t]*(?:#[^\n]*)?(?:\n|\z)"#,
    )?;
    let mut values = Bindings::new();
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    while !rest.is_empty() {
        if rest.starts_with('#') {
            rest = rest
                .split_once('\n')
                .map_or("", |(_, tail)| tail.trim_start());
            continue;
        }
        let fields = entry.captures(rest).with_context(|| {
            let line = text[..text.len() - rest.len()]
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
                + 1;
            format!("invalid form input on line {line}")
        })?;
        let value = if let Some(quoted) = fields.get(3) {
            quoted.as_str().replace("\\n", "\n").replace("\\r", "\r")
        } else if let Some(quoted) = fields.get(2).or_else(|| fields.get(4)) {
            quoted.as_str().to_owned()
        } else {
            fields.get(5).map_or("", |m| m.as_str().trim()).to_owned()
        };
        values.insert(fields[1].to_owned(), value);
        rest = rest[fields[0].len()..].trim_start();
    }
    Ok(values)
}

impl Inputs {
    pub fn load(path: Option<&Path>, configured: Option<Value>) -> Result<Self> {
        let mut values = match configured {
            Some(data) => serde_json::from_value::<Bindings>(data)
                .map_err(|_| anyhow::anyhow!("secrets must map names to strings"))?,
            None => Bindings::new(),
        };
        if let Some(path) = path {
            let file = std::fs::File::open(path).context("opening the form input file")?;
            ensure!(
                file.metadata()?.is_file(),
                "expected a regular form input file"
            );
            let mut text = String::new();
            file.take((MAX_FILE + 1) as u64).read_to_string(&mut text)?;
            ensure!(text.len() <= MAX_FILE, "form input file exceeds 64 KiB");
            values.extend(dotenv(&text)?);
        }
        // Empty values are ordinary text. In particular, an empty
        // pattern must never insert markers at every character boundary.
        values.retain(|_, value| !value.is_empty());
        if values.is_empty() {
            return Ok(Self::default());
        }
        ensure!(values.len() <= 128, "expected at most 128 form inputs");
        let mut remaining = MAX_FILE;
        let mut markers = Bindings::new();
        for (name, value) in &values {
            ensure!(
                !name.is_empty()
                    && name.len() <= 128
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "invalid form input name"
            );
            remaining = remaining
                .checked_sub(value.len())
                .context("form inputs exceed 64 KiB")?;
            markers
                .entry(value.clone())
                .or_insert_with(|| format!("<secret>{name}</secret>"));
        }
        // Prefer the longest value at the same offset, then advance
        // past it. Never feed a marker back through a second replacement.
        let mut literals: Vec<_> = markers.keys().collect();
        literals.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let alternatives = literals
            .into_iter()
            .map(|s| regex::escape(s))
            .collect::<Vec<_>>();
        let pattern = Regex::new(&alternatives.join("|"))
            .map_err(|_| anyhow::anyhow!("form input patterns exceed the matching budget"))?;
        Ok(Self {
            values,
            markers,
            pattern: Some(pattern),
        })
    }

    pub fn active(&self) -> bool {
        self.pattern.is_some()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    // Only explicit form tools perform a whole-value lookup. Selectors,
    // script source, URLs, checkbox states and select labels are literal.
    pub fn resolve(&self, name: &str, p: &mut Value) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        let mut remaining: usize = 1 << 20;
        let mut replace = |slot: &mut Value| -> Result<()> {
            if let Some(value) = slot.as_str().and_then(|key| self.values.get(key)) {
                remaining = remaining
                    .checked_sub(value.len())
                    .context("form inputs exceed 1 MiB")?;
                *slot = Value::String(value.clone());
            }
            Ok(())
        };
        if name == "type" {
            replace(&mut p["text"])?;
        } else if name == "fill_form"
            && let Some(fields) = p["fields"].as_array_mut()
        {
            for field in fields {
                if matches!(
                    field["type"].as_str().unwrap_or("textbox"),
                    "text" | "textbox" | "slider"
                ) && let Some(value) = field.get_mut("value")
                {
                    replace(value)?;
                }
            }
        }
        Ok(())
    }

    pub fn mask<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let Some(pattern) = &self.pattern else {
            return Cow::Borrowed(text);
        };
        let mut output = String::new();
        let mut start = 0;
        for hit in pattern.find_iter(text) {
            output.push_str(&text[start..hit.start()]);
            output.push_str(&self.markers[hit.as_str()]);
            // Repeated one-character values must not turn a bounded
            // observation into hundreds of megabytes of markers.
            if output.len() > text.len().saturating_mul(3).max(1024) {
                return Cow::Owned("<redacted>".to_owned());
            }
            start = hit.end();
        }
        if start == 0 {
            return Cow::Borrowed(text);
        }
        output.push_str(&text[start..]);
        Cow::Owned(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quoted_input_and_literal_placeholders() {
        let fields = dotenv("\u{feff}# comment\r\nexport SAMPLE = ' demo#1 '\nAB=\"hello\\nworld\" # x\nBLANK=\nC=$SAMPLE\n").unwrap();
        assert_eq!(fields["SAMPLE"], " demo#1 ");
        assert_eq!(fields["AB"], "hello\nworld");
        assert_eq!(fields["C"], "$SAMPLE");
        assert!(fields["BLANK"].is_empty());
        assert!(
            dotenv("OK=demo\nX='unfinished")
                .unwrap_err()
                .to_string()
                .ends_with("line 2")
        );
    }

    #[test]
    fn replacement_is_single_pass_and_bounded() {
        let inputs = Inputs::load(
            None,
            Some(json!({"A":"test","B":"test+","C":"secret","D":"~"})),
        )
        .unwrap();
        assert_eq!(
            inputs.mask("test+test"),
            "<secret>B</secret><secret>A</secret>"
        );
        assert_eq!(inputs.mask(&"~".repeat(4096)), "<redacted>");
        let mut fields =
            json!({"fields":[{"value":"B"},{"value":"B","type":"combobox"},{"value":"B!"}]});
        inputs.resolve("fill_form", &mut fields).unwrap();
        assert_eq!(fields["fields"][0]["value"], "test+");
        assert_eq!(fields["fields"][1]["value"], "B");
        assert_eq!(fields["fields"][2]["value"], "B!");
    }
}

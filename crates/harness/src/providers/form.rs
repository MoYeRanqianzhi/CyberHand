//! A form shows the effective capabilities but writes only edited fields.
//! Inherited connection settings are placeholders, so clearing an override
//! restores inheritance without copying a provider URL into every model.
use super::{Language, store::Catalog};
use anyhow::{Context, Result, ensure};
use cyberhand_config::Model;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

pub const APIS: [&str; 10] = [
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
    "qwen-realtime",
    "openai-asr",
    "deepseek-asr",
    "elevenlabs-asr",
    "openai-tts",
    "deepseek-tts",
    "elevenlabs-tts",
];
pub const KINDS: [&str; 7] = ["chat", "omni", "asr", "tts", "decision", "image", "video"];
pub const MODES: [&str; 6] = [
    "text",
    "image",
    "audio",
    "video",
    "live_audio",
    "live_video",
];
pub const AUTO: &str = "";
// The service choosing its own effort is an explicit JSON null. The
// automatic choice omits the field and uses the catalog recommendation.
pub const SERVICE: &str = "\0";

type Fields = BTreeMap<&'static str, String>;

pub struct Form {
    pub model: bool,
    pub existing: Option<String>,
    pub advanced: bool,
    pub secret: Zeroizing<String>,
    pub clear_key: bool,
    pub inherited: String,
    data: Fields,
    initial: Fields,
}

fn modes(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "tts" => ("text", "audio"),
        "asr" => ("audio", "text"),
        "image" => ("text", "image"),
        "video" => ("text", "video"),
        _ => ("text", "text"),
    }
}

fn family(api: &str) -> &'static str {
    if api.ends_with("-asr") {
        "asr"
    } else if api.ends_with("-tts") {
        "tts"
    } else {
        "chat"
    }
}

pub fn string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        v => v.to_string(),
    }
}

pub fn api_name(model: &Model) -> String {
    string(&json!(model.api))
}

impl Form {
    fn blank(model: bool, existing: Option<&str>) -> Self {
        Self {
            model,
            existing: existing.map(str::to_owned),
            advanced: false,
            secret: Zeroizing::new(String::new()),
            clear_key: false,
            inherited: String::new(),
            data: Fields::new(),
            initial: Fields::new(),
        }
    }

    pub fn provider(catalog: &Catalog, name: Option<&str>) -> Self {
        let id = name.unwrap_or_default();
        let mut form = Self::blank(false, name);
        let p = catalog.provider(id);
        form.data.insert("id", id.into());
        for k in ["base_url", "api_key_env", "session_header"] {
            form.data.insert(k, string(&p[k]));
        }
        form.data
            .insert("api", p["api"].as_str().unwrap_or(APIS[0]).into());
        form.initial = form.data.clone();
        form
    }

    pub fn model(catalog: &Catalog, provider: &str, model: Option<&Model>) -> Self {
        let id = model.map(|m| m.id.as_str());
        let mut form = Self::blank(true, id);
        form.inherited = catalog.api(provider).to_owned();
        let data = &mut form.data;
        if let Some(m) = model {
            let display = json!(m);
            let raw = catalog.definition(provider, &m.id);
            data.insert("id", m.id.clone());
            data.insert("name", string(&raw["name"]));
            for k in [
                "api",
                "base_url",
                "api_key_env",
                "session_header",
                "skydive_url",
                "jpeg_stream_url",
            ] {
                data.insert(k, string(&raw[k]));
            }
            for k in [
                "type",
                "tools",
                "web_search",
                "supports_skydive",
                "input",
                "output",
                "efforts",
                "context_window",
                "cache_ttl_minutes",
                "max_tokens",
            ] {
                data.insert(k, string(&display[k]));
            }
            for (key, price) in [
                ("cost_input", "input"),
                ("cost_output", "output"),
                ("cost_read", "cache_read"),
                ("cost_write", "cache_write"),
            ] {
                data.insert(key, string(&display["cost"][price]));
            }
            data.insert(
                "default_effort",
                match raw.get("default_effort") {
                    Some(Value::Null) => SERVICE.to_owned(),
                    Some(e) => string(e),
                    None => AUTO.into(),
                },
            );
        } else {
            let kind = family(&form.inherited);
            data.insert("type", kind.into());
            data.insert("input", modes(kind).0.into());
            data.insert("output", modes(kind).1.into());
            data.insert("tools", (kind == "chat").to_string());
        }
        form.initial = form.data.clone();
        form
    }

    pub fn duplicate(&mut self) {
        // Copy capabilities and limits for another deployment at this
        // provider. An explicit key variable or URL needs fresh consent.
        self.existing = None;
        for key in [
            "id",
            "name",
            "api_key_env",
            "base_url",
            "skydive_url",
            "jpeg_stream_url",
            "supports_skydive",
        ] {
            self.data.remove(key);
        }
        self.initial = self.data.clone();
    }

    pub fn dirty(&self) -> bool {
        self.data != self.initial || self.clear_key || !self.secret.is_empty()
    }

    pub fn destination_changed(&self) -> bool {
        self.existing.is_some()
            && ["base_url", "skydive_url", "jpeg_stream_url"]
                .iter()
                .any(|k| self.data.get(k) != self.initial.get(k))
    }

    pub fn get(&self, key: &str) -> &str {
        self.data.get(key).map_or("", String::as_str)
    }

    pub fn effective_api(&self) -> &str {
        if self.get("api").is_empty() {
            &self.inherited
        } else {
            self.get("api")
        }
    }

    pub fn set(&mut self, key: &'static str, value: String) {
        let previous = self.get("type").to_owned();
        self.data.insert(key, value);
        if !self.model || !matches!(key, "api" | "type") {
            return;
        }
        // Keep the two protocol families in step. Switching a speech
        // deployment to a conversational protocol must not leave a
        // plausible-looking row that the catalog will always reject.
        let family = family(self.effective_api());
        if key == "api" {
            if family != "chat" || matches!(previous.as_str(), "tts" | "asr") {
                self.data.insert("type", family.into());
            }
        } else {
            let required = match self.get("type") {
                "asr" => "asr",
                "tts" => "tts",
                _ => "chat",
            };
            if family != required {
                let api = if self::family(&self.inherited) == required {
                    ""
                } else {
                    match required {
                        "asr" => "openai-asr",
                        "tts" => "openai-tts",
                        _ => APIS[0],
                    }
                };
                self.data.insert("api", api.into());
            }
        }
        let kind = self.get("type");
        // Chat and Omni use the same protocol family. Reclassifying a
        // deployment must not drop its selected media or tool support.
        if kind != previous
            && !(matches!(kind, "chat" | "omni") && matches!(previous.as_str(), "chat" | "omni"))
        {
            let (input, output) = modes(kind);
            let tools = matches!(kind, "chat" | "omni");
            self.data.insert("tools", tools.to_string());
            self.data.insert("input", input.into());
            self.data.insert("output", output.into());
        }
    }

    pub fn enabled(&self, key: &str) -> bool {
        self.get(key) == "true"
    }

    pub fn has_mode(&self, key: &str, mode: &str) -> bool {
        self.get(key).split(',').any(|m| m.trim() == mode)
    }

    pub fn toggle(&mut self, key: &'static str, mode: &'static str) {
        if mode.is_empty() {
            self.set(key, (!self.enabled(key)).to_string());
        } else {
            let mut values: Vec<_> = MODES
                .into_iter()
                .filter(|m| self.has_mode(key, m) != (*m == mode))
                .collect();
            if values.is_empty() {
                values.push(mode);
            }
            self.set(key, values.join(", "));
        }
    }

    // Keep the provider's models array and every field the form left
    // alone. This avoids pinning an inherited protocol or a computed
    // default effort when the user only changes the display name.
    pub fn fields(&self, mut raw: Value, lang: Language) -> Result<Value> {
        let id = self.get("id").trim();
        ensure!(
            !id.is_empty()
                && !id.chars().any(char::is_control)
                && (self.model || !id.contains('/')),
            "{}",
            lang.tr(
                "请填写有效的 ID，渠道 ID 不能包含 /",
                "Enter an ID. Provider IDs cannot contain /."
            )
        );
        if !raw.is_object() {
            raw = json!({});
        }
        if self.model {
            raw["id"] = json!(id);
        }
        let mut cost = raw.get("cost").cloned().unwrap_or(Value::Null);
        let mut changed_price = false;
        for (&key, text) in &self.data {
            if key == "id" || (self.existing.is_some() && self.initial.get(key) == Some(text)) {
                continue;
            }
            let s = text.trim();
            if key.starts_with("cost_") {
                let price = match key {
                    "cost_input" => "input",
                    "cost_output" => "output",
                    "cost_read" => "cache_read",
                    _ => "cache_write",
                };
                changed_price = true;
                if s.is_empty() {
                    if let Some(c) = cost.as_object_mut() {
                        c.remove(price);
                    }
                } else {
                    let e = lang.tr("价格应为非负数", "Prices must be nonnegative numbers.");
                    let value: f64 = s.parse().context(e)?;
                    ensure!(value.is_finite() && value >= 0., "{e}");
                    cost[price] = json!(value);
                }
                continue;
            }
            if s.is_empty() && key != "efforts" {
                raw.as_object_mut().unwrap().remove(key);
                continue;
            }
            raw[key] = match key {
                "input" | "output" | "efforts" => json!(
                    s.split([',', '，'])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                ),
                "tools" | "web_search" | "supports_skydive" => json!(s == "true"),
                "context_window" | "max_tokens" | "cache_ttl_minutes" => {
                    let n = s
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n > 0 && (key == "context_window" || *n <= u32::MAX as u64))
                        .with_context(|| {
                            format!(
                                "{key}  {}",
                                lang.tr("请输入正整数", "Enter a positive integer.")
                            )
                        })?;
                    json!(n)
                }
                "default_effort" if s == SERVICE => Value::Null,
                "api_key_env" => {
                    ensure!(
                        !s.contains(['=', '\0']) && !s.chars().any(char::is_whitespace),
                        "{}",
                        lang.tr("请填写环境变量名称", "Enter an environment variable name.")
                    );
                    json!(s)
                }
                "session_header" => {
                    let name = http::HeaderName::from_bytes(s.as_bytes()).ok();
                    ensure!(
                        name.is_some_and(
                            |h| h.as_str().starts_with("x-") && h.as_str() != "x-api-key"
                        ),
                        "{}",
                        lang.tr(
                            "会话请求头须以 X- 开头，且不能是 X-Api-Key",
                            "Use an X- header other than X-Api-Key."
                        )
                    );
                    json!(s)
                }
                _ => json!(s),
            };
        }
        if changed_price {
            if cost.as_object().is_none_or(|c| c.is_empty()) {
                raw.as_object_mut().unwrap().remove("cost");
            } else {
                raw["cost"] = cost;
            }
        }
        Ok(raw)
    }
}

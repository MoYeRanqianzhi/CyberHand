//! Provider defaults are applied after merging individual model definitions.
//! Capabilities belong to the selected deployment, never to a name heuristic.
use crate::jsonc;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    #[default]
    Chat,
    Openai,
    Anthropic,
}

/// Input and output are independent. In particular, an image, speech or
/// video generator need not list text among its output modalities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
}

/// Optional prices per million tokens. Missing prices are unknown, not zero.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cost {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

/// A resolved catalog entry. Only public capability metadata is serialized
/// for discovery. Connection settings and the key source stay local.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    #[serde(skip)]
    pub provider: String,
    #[serde(alias = "model")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub api: Api,
    pub input: Vec<Modality>,
    pub output: Vec<Modality>,
    pub tools: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub cost: Option<Cost>,
    #[serde(default)]
    pub supports_skydive: bool,
    #[serde(default, skip_serializing)]
    pub base_url: String,
    #[serde(default, skip_serializing)]
    pub image_url: String,
    #[serde(default, skip_serializing)]
    pub skydive_url: String,
    #[serde(default, skip_serializing)]
    pub jpeg_stream_url: String,
    #[serde(default, skip_serializing)]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing)]
    pub session_header: Option<String>,
}

type Fields = Map<String, Value>;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    providers: BTreeMap<String, Provider>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Provider {
    api: Option<Api>,
    base_url: Option<String>,
    api_key_env: Option<String>,
    session_header: Option<String>,
    models: Vec<Fields>,
}

fn unique<T: PartialEq>(values: &[T]) -> bool {
    values
        .iter()
        .enumerate()
        .all(|(i, v)| !values[..i].contains(v))
}

fn resolve(provider: &str, mut fields: Fields, legacy: bool) -> Result<Model> {
    let kind = fields.entry("type").or_insert(json!("chat"));
    let tools = matches!(kind.as_str(), Some("chat" | "omni"));
    fields.entry("tools").or_insert(json!(tools));
    // Old image_url profiles predate the explicit modality lists. New entries
    // default to text only, so missing metadata cannot cause an image upload.
    let input = if !legacy {
        json!(["text"])
    } else if fields.get("supports_skydive") == Some(&Value::Bool(true)) {
        json!(["text", "image", "video"])
    } else {
        json!(["text", "image"])
    };
    fields.entry("input").or_insert(input);
    fields.entry("output").or_insert(json!(["text"]));
    let mut model: Model = serde_json::from_value(Value::Object(fields))?;
    model.provider = provider.into();
    ensure!(
        !model.id.trim().is_empty() && !model.kind.trim().is_empty(),
        "empty model id or type"
    );
    if model.name.is_empty() {
        model.name.clone_from(&model.id);
    }
    for modes in [&model.input, &model.output] {
        ensure!(
            !modes.is_empty() && unique(modes),
            "expected a nonempty list of distinct modalities"
        );
    }
    ensure!(
        unique(&model.efforts) && model.efforts.iter().all(|e| !e.is_empty() && e.trim() == e),
        "invalid or duplicate effort"
    );
    ensure!(
        model
            .default_effort
            .as_ref()
            .is_none_or(|e| model.efforts.contains(e)),
        "default_effort must be listed in efforts"
    );
    ensure!(
        model.max_tokens != Some(0) && model.context_window != Some(0),
        "token limits must be positive"
    );
    if let Some(c) = &model.cost {
        ensure!(
            [c.input, c.output, c.cache_read, c.cache_write]
                .into_iter()
                .flatten()
                .all(|v| v >= 0.0),
            "model prices must be nonnegative"
        );
    }
    Ok(model)
}

pub(crate) fn catalog(
    home: &Path,
    legacy: BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Model>> {
    let builtin: Catalog = serde_json::from_str(include_str!("models.json"))?;
    let custom: Catalog = jsonc::read(home, "models")?;
    let mut providers = builtin.providers;
    for (name, user) in custom.providers {
        let p = providers.entry(name).or_default();
        p.api = user.api.or(p.api);
        p.base_url = user.base_url.or(p.base_url.take());
        p.api_key_env = user.api_key_env.or(p.api_key_env.take());
        p.session_header = user.session_header.or(p.session_header.take());
        // Within one file a duplicate is a mistake. Across files merge by id
        // so changing an effort or a price preserves other capabilities.
        let mut seen = BTreeSet::new();
        for fields in user.models {
            let id = fields
                .get("id")
                .and_then(Value::as_str)
                .context("model needs a string id")?;
            ensure!(seen.insert(id.to_owned()), "duplicate model id {id}");
            if let Some(entry) = p
                .models
                .iter_mut()
                .find(|m| m.get("id") == fields.get("id"))
            {
                entry.extend(fields);
            } else {
                p.models.push(fields);
            }
        }
    }
    let mut models = BTreeMap::new();
    for (name, p) in providers {
        ensure!(
            !name.trim().is_empty() && !name.contains('/'),
            "invalid provider name"
        );
        for mut fields in p.models {
            if let Some(api) = p.api {
                fields.entry("api").or_insert(json!(api));
            }
            if let Some(url) = &p.base_url {
                fields.entry("base_url").or_insert(json!(url));
            }
            if let Some(key) = &p.api_key_env {
                fields.entry("api_key_env").or_insert(json!(key));
            }
            if let Some(header) = &p.session_header {
                fields.entry("session_header").or_insert(json!(header));
            }
            let model = resolve(&name, fields, false)
                .with_context(|| format!("invalid model under {name}"))?;
            models.insert(format!("{name}/{}", model.id), model);
        }
    }
    for (name, fields) in legacy {
        ensure!(
            !name.is_empty() && !name.contains('/'),
            "invalid inline model profile"
        );
        let model = resolve(&name, serde_json::from_value(fields)?, true)?;
        models.insert(name, model);
    }
    Ok(models)
}

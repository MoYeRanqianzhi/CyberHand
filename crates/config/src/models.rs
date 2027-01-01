//! Provider defaults apply only to deployments in the user's catalog.
//! Capabilities belong to the selected deployment, never to a name heuristic.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// A provider owns an address and credentials. Its deployments can speak
/// unrelated protocols, including different ones for each direction of audio.
/// Only the matching protocol family can enter a transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Api {
    Language(LanguageApi),
    Tts(TtsApi),
    Asr(AsrApi),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LanguageApi {
    OpenaiCompletions,
    OpenaiResponses,
    AnthropicMessages,
    QwenRealtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum TtsApi {
    #[serde(rename = "openai-tts")]
    Openai,
    #[serde(rename = "deepseek-tts")]
    Deepseek,
    #[serde(rename = "elevenlabs-tts")]
    Elevenlabs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum AsrApi {
    #[serde(rename = "openai-asr")]
    Openai,
    #[serde(rename = "deepseek-asr")]
    Deepseek,
    #[serde(rename = "elevenlabs-asr")]
    Elevenlabs,
}

impl Default for Api {
    fn default() -> Self {
        Self::Language(LanguageApi::OpenaiCompletions)
    }
}

impl<'de> Deserialize<'de> for Api {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, IntoDeserializer};
        let name = String::deserialize(d)?;
        // Reject obsolete names before choosing a family. A generic untagged
        // error would hide the replacement and make a typo hard to locate.
        let replacement = match name.as_str() {
            "chat" => Some("openai-completions"),
            "openai" => Some("openai-responses"),
            "anthropic" => Some("anthropic-messages"),
            _ => None,
        };
        if let Some(new) = replacement {
            return Err(D::Error::custom(format!(
                "unsupported api '{name}', use '{new}' for language models"
            )));
        }
        if name.ends_with("-tts") {
            TtsApi::deserialize(name.into_deserializer()).map(Self::Tts)
        } else if name.ends_with("-asr") {
            AsrApi::deserialize(name.into_deserializer()).map(Self::Asr)
        } else {
            LanguageApi::deserialize(name.into_deserializer()).map(Self::Language)
        }
    }
}

/// Input and output are independent. In particular, an image, speech or
/// video generator need not list text among its output modalities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
    /// Timed desktop frames on a live connection, separate from video files.
    LiveVideo,
    /// A live microphone or streamed speech, independent of audio files.
    LiveAudio,
}

/// Optional prices per million tokens. Missing prices are unknown, not zero.
#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Cost {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

/// A resolved catalog entry. Only public capability metadata is serialized
/// for discovery. Connection settings and the key source stay local.
#[derive(Clone, Deserialize, Serialize, PartialEq)]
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
    /// Native search depends on the deployment as well as the API family.
    #[serde(default)]
    pub web_search: bool,
    /// The deployment implements the Responses reasoning deadline and
    /// hosted clock. Never infer gateway features from a branded model ID.
    #[serde(default)]
    pub supports_persistent: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Resolved per deployment. An explicit null in models.json leaves the
    /// decision to the service, even for models with a known recommendation.
    #[serde(default)]
    pub default_effort: Option<String>,
    /// Inference service tiers are billed independently of reasoning.
    /// Never opt a deployment into one based on its name or effort list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speeds: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_speed: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    /// The operator's cache retention estimate for this deployment.
    /// It never changes a model request or promises a provider cache hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ttl_minutes: Option<u32>,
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
    // A custom destination must opt in to a key source. A stored secret
    // indexed only by provider name belongs to the original destination.
    #[serde(skip)]
    pub(crate) separate_auth: bool,
    #[serde(default, skip_serializing)]
    pub session_header: Option<String>,
}

type Fields = Map<String, Value>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Catalog {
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

// The live microphone guard and the persisted idle-compaction guard
// must agree on what constitutes a different deployment. Keep the
// identity private: serializing a public Model must never expose URLs.
#[derive(PartialEq, Serialize)]
struct Destination<'a> {
    provider: &'a str,
    id: &'a str,
    kind: &'a str,
    api: Api,
    base_url: &'a str,
    image_url: &'a str,
    skydive_url: &'a str,
    jpeg_stream_url: &'a str,
    api_key_env: Option<&'a str>,
    separate_auth: bool,
    session_header: Option<&'a str>,
}

impl Model {
    fn destination(&self) -> Destination<'_> {
        Destination {
            provider: &self.provider,
            id: &self.id,
            kind: &self.kind,
            api: self.api,
            base_url: &self.base_url,
            image_url: &self.image_url,
            skydive_url: &self.skydive_url,
            jpeg_stream_url: &self.jpeg_stream_url,
            api_key_env: self.api_key_env.as_deref(),
            separate_auth: self.separate_auth,
            session_header: self.session_header.as_deref(),
        }
    }

    /// Record only a comparison token in a completed turn. An unattended
    /// summary after a restart needs to recognize a changed endpoint even
    /// when its display ID was reused. Never resolve or hash credentials.
    pub fn destination_id(&self) -> String {
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &self.destination())
            .expect("writing strings and flags to a digest cannot fail");
        format!("{:x}", hash.finalize())
    }

    /// Compare the wire destination for a draft that remains in memory
    /// across a catalog reload. Display metadata and pricing may change.
    /// This does not validate input modalities or grant access to a key.
    pub fn same_destination(&self, other: &Self) -> bool {
        self.destination() == other.destination()
    }

    /// Shared with the catalog editor. Commands reserve "default" for
    /// clearing an override, never for a provider-specific identifier.
    pub fn valid_speed(s: &str) -> bool {
        s != "default"
            && s.starts_with(|c: char| c.is_ascii_lowercase())
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
    }

    /// A provider may charge a premium for a tier. Resolve only explicit
    /// declarations, before sending input or falling back to another route.
    pub fn resolve_speed<'a>(&'a self, requested: Option<&'a str>) -> Result<Option<&'a str>> {
        let Some(speed) = requested.or(self.default_speed.as_deref()) else {
            return Ok(None);
        };
        ensure!(
            !self.speeds.is_empty(),
            "unsupported speed for {} (no speeds declared)",
            self.id
        );
        ensure!(
            self.speeds.iter().any(|s| s == speed),
            "unsupported speed for {} (available: {})",
            self.id,
            self.speeds.join(", ")
        );
        Ok(Some(speed))
    }

    /// Narrow the protocol once at the boundary so language request and
    /// event codecs never need catch-all branches for audio-only services.
    pub fn language_api(&self) -> Result<LanguageApi> {
        match self.api {
            Api::Language(api) => Ok(api),
            _ => anyhow::bail!("expected a language model API"),
        }
    }

    /// A catalog can describe more modalities than its wire protocol
    /// carries. Check both before offering an input or opening its file.
    pub fn supports_input(&self, modality: Modality) -> bool {
        self.input.contains(&modality)
            && match modality {
                Modality::Text | Modality::Image => true,
                Modality::Audio => self.api != Api::Language(LanguageApi::AnthropicMessages),
                Modality::Video => self.api == Api::Language(LanguageApi::OpenaiCompletions),
                Modality::LiveVideo | Modality::LiveAudio => {
                    self.api == Api::Language(LanguageApi::QwenRealtime)
                }
            }
    }
}

fn unique<T: PartialEq>(values: &[T]) -> bool {
    values
        .iter()
        .enumerate()
        .all(|(i, v)| !values[..i].contains(v))
}

// OpenAI Codex, codex-rs/models-manager/models.json at 3cf6869,
// default_reasoning_level. Match complete deployment IDs only. Gateways
// can publish a subset of levels or an unrelated model behind an alias.
// These are preferences, never a source of model capabilities.
fn recommended_effort(model: &Model) -> Option<String> {
    if !matches!(
        model.api,
        Api::Language(LanguageApi::OpenaiCompletions | LanguageApi::OpenaiResponses)
    ) || !matches!(model.kind.as_str(), "chat" | "omni")
        || model.supports_skydive
        || !model.jpeg_stream_url.is_empty()
    {
        return None;
    }
    let level = match model.id.as_str() {
        "gpt-6.3-astra"
        | "gpt-6.2-sol"
        | "gpt-6.2-astra"
        | "gpt-6-astra"
        | "gpt-6.1-sol"
        | "gpt-6.1-terra"
        | "gpt-5.6-sol"
        | "gpt-daybreak-blue-latest" => "low",
        "gpt-6-sol"
        | "gpt-6-luna"
        | "gpt-5.6-terra"
        | "gpt-5.6-luna"
        | "gpt-daybreak-red-latest"
        | "gpt-5.5"
        | "codex-auto-review" => "medium",
        _ => return None,
    };
    model.efforts.iter().find(|e| *e == level).cloned()
}

fn resolve(provider: &str, mut fields: Fields, legacy: bool) -> Result<Model> {
    let kind = fields.entry("type").or_insert(json!("chat"));
    let tools = matches!(kind.as_str(), Some("chat" | "omni"));
    fields.entry("tools").or_insert(json!(tools));
    // Only the original screen transports predate explicit modality lists.
    // A plain language endpoint says nothing about image support, even if
    // the user defined it inline. Never offer a screenshot on that basis.
    let input = if legacy && fields.get("supports_skydive") == Some(&Value::Bool(true)) {
        json!(["text", "image", "video"])
    } else if legacy
        && ["image_url", "jpeg_stream_url"].iter().any(|key| {
            fields
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        })
    {
        json!(["text", "image"])
    } else {
        json!(["text"])
    };
    fields.entry("input").or_insert(input);
    fields.entry("output").or_insert(json!(["text"]));
    let inherit_effort = !fields.contains_key("default_effort");
    let mut model: Model = serde_json::from_value(Value::Object(fields))?;
    if inherit_effort {
        model.default_effort = recommended_effort(&model);
    }
    model.provider = provider.into();
    ensure!(
        !model.supports_persistent
            || (model.api == Api::Language(LanguageApi::OpenaiResponses)
                && model.tools
                && model.input.contains(&Modality::Text)
                && model.output.contains(&Modality::Text)),
        "supports_persistent requires openai-responses, text input/output and tools for {}",
        model.id
    );
    // The string formerly used by some clients as an effort sentinel
    // has no wire meaning on Responses. Reject it before a user can
    // accidentally send it as an ordinary level through any caller.
    ensure!(
        model.api != Api::Language(LanguageApi::OpenaiResponses)
            || !model
                .efforts
                .iter()
                .any(|v| v.eq_ignore_ascii_case("persistent")),
        "persistent is a mode. Set supports_persistent on the model and enable agent.persistent"
    );
    // Realtime accepts completed recordings, still frames and local function
    // definitions. Server search and reasoning levels have no wire fields.
    if model.api == Api::Language(LanguageApi::QwenRealtime) {
        ensure!(
            !model.web_search && model.efforts.is_empty(),
            "qwen-realtime does not support hosted search or effort"
        );
    }
    // Keep the allowlist open to gateway-specific service tiers. "default"
    // is the reset action in the picker. "standard" explicitly requests
    // standard processing even if the provider's project default is faster.
    ensure!(
        model.speeds.is_empty()
            || matches!(
                model.api,
                Api::Language(
                    LanguageApi::OpenaiCompletions
                        | LanguageApi::OpenaiResponses
                        | LanguageApi::AnthropicMessages
                )
            ),
        "speeds require an HTTP language API"
    );
    ensure!(
        unique(&model.speeds) && model.speeds.iter().all(|s| Model::valid_speed(s)),
        "invalid or duplicate speed (use lowercase tier names, standard for normal speed)"
    );
    ensure!(
        model
            .default_speed
            .as_ref()
            .is_none_or(|s| model.speeds.contains(s)),
        "default_speed must be listed in speeds"
    );
    // Recognition and synthesis are opt-in. In particular, inheriting a
    // conversational API must never silently route a microphone upload.
    match (model.kind.as_str(), model.api) {
        ("tts", Api::Tts(_)) | ("asr", Api::Asr(_)) => {}
        ("tts", _) => anyhow::bail!("tts model {} requires a -tts api", model.id),
        ("asr", _) => anyhow::bail!("asr model {} requires an -asr api", model.id),
        (_, Api::Language(_)) => {}
        _ => anyhow::bail!(
            "speech api requires a matching tts or asr type for {}",
            model.id
        ),
    }
    // A complete image_url enables the original Chat action-line protocol.
    // Catalog entries always use native functions, regardless of API family.
    ensure!(
        model.image_url.is_empty()
            || (legacy && model.api == Api::default() && model.base_url.is_empty()),
        "image_url is reserved for inline Chat profiles, use base_url in models.json"
    );
    if legacy {
        model.separate_auth = true;
        model.api_key_env = model.api_key_env.filter(|key| !key.is_empty());
    }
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
    ensure!(
        model.cache_ttl_minutes != Some(0),
        "cache_ttl_minutes must be positive"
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
    custom: Catalog,
    legacy: BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Model>> {
    // A model must originate in a user file. Preserving the distinction
    // between a missing catalog and a configured deployment also prevents
    // a provider name from silently selecting an endpoint or key source.
    let mut models = BTreeMap::new();
    for (name, p) in custom.providers {
        ensure!(
            !name.trim().is_empty() && !name.contains('/'),
            "invalid provider name"
        );
        for mut fields in p.models {
            ensure!(
                fields.get("id").is_some_and(Value::is_string),
                "model needs a string id"
            );
            // Compare the model override before filling in provider defaults.
            // A model naming its own destination can opt into an explicit
            // key variable at that same level.
            let own_url = fields
                .get("base_url")
                .and_then(Value::as_str)
                .is_some_and(|url| {
                    p.base_url
                        .as_deref()
                        .is_none_or(|base| base.trim_end_matches('/') != url.trim_end_matches('/'))
                });
            let own_destination = own_url
                || fields.contains_key("skydive_url")
                || fields.contains_key("jpeg_stream_url");
            if let Some(api) = p.api {
                fields.entry("api").or_insert(json!(api));
            }
            if let Some(url) = &p.base_url {
                fields.entry("base_url").or_insert(json!(url));
            }
            if !own_destination && let Some(key) = &p.api_key_env {
                fields.entry("api_key_env").or_insert(json!(key));
            }
            if let Some(header) = &p.session_header {
                fields.entry("session_header").or_insert(json!(header));
            }
            let mut model = resolve(&name, fields, false)
                .with_context(|| format!("invalid model under {name}"))?;
            model.separate_auth = own_destination;
            let id = format!("{name}/{}", model.id);
            ensure!(!models.contains_key(&id), "duplicate model id {id}");
            models.insert(id, model);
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

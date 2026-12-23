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
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cost {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

/// Public native-app registration issued for this deployment. A desktop
/// binary cannot protect a client secret. PKCE binds the browser callback
/// to the process that initiated it. Port zero chooses a free loopback port.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkydiveOAuth {
    pub issuer: String,
    pub client_id: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub redirect_port: u16,
}

/// A resolved catalog entry. Only public capability metadata is serialized
/// for discovery. Connection settings and the key source stay local.
#[derive(Clone, Deserialize, Serialize)]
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
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Resolved per deployment. An explicit null in models.json leaves the
    /// decision to the service, even for models with a known recommendation.
    #[serde(default)]
    pub default_effort: Option<String>,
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
    /// Discovery and a fixed signaling address are distinct destinations.
    /// A service can assign a different model to each signed-in account.
    #[serde(default, skip_serializing)]
    pub skydive_backend_url: String,
    #[serde(default, skip_serializing)]
    pub skydive_oauth: Option<SkydiveOAuth>,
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
    #[serde(skip)]
    redirected: bool,
}

impl Model {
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

    /// Skydive is a separate WebRTC destination. Its media grants do not
    /// enable uploads to the profile's ordinary language or dictation API.
    /// A Qwen profile keeps its own full-duplex route unambiguously.
    pub fn skydive_call_endpoint(&self) -> Option<&str> {
        let destination = if self.skydive_url.is_empty() {
            &self.skydive_backend_url
        } else {
            &self.skydive_url
        };
        (self.supports_skydive
            && !destination.is_empty()
            && matches!(self.api, Api::Language(api) if api != LanguageApi::QwenRealtime)
            && self.input.contains(&Modality::LiveVideo)
            && self.input.contains(&Modality::LiveAudio)
            && self.output.contains(&Modality::LiveAudio))
        .then_some(destination)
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
    // A dedicated RTC profile needs neither a language URL nor native
    // function tools. Media still requires an explicit live modality.
    if kind == "skydive" {
        fields.entry("supports_skydive").or_insert(json!(true));
    }
    fields.entry("tools").or_insert(json!(tools));
    // Old image_url profiles predate the explicit modality lists. New entries
    // default to text only, so missing metadata cannot cause an image upload.
    let input = if !legacy {
        json!(["text"])
    } else if fields.get("supports_skydive") == Some(&Value::Bool(true)) {
        json!(["text", "image", "live_video"])
    } else {
        json!(["text", "image"])
    };
    fields.entry("input").or_insert(input);
    fields.entry("output").or_insert(json!(["text"]));
    let inherit_effort = !fields.contains_key("default_effort");
    let mut model: Model = serde_json::from_value(Value::Object(fields))?;
    if inherit_effort {
        model.default_effort = recommended_effort(&model);
    }
    model.provider = provider.into();
    // Discovery changes the wire model and has its own credentials.
    // Do not let a language or speech profile inherit that authority.
    model.separate_auth = !model.skydive_backend_url.is_empty() || model.skydive_oauth.is_some();
    ensure!(
        model.skydive_backend_url.is_empty()
            || (model.kind == "skydive" && model.skydive_url.is_empty()),
        "skydive_backend_url requires a dedicated Skydive model without skydive_url"
    );
    if let Some(auth) = &model.skydive_oauth {
        ensure!(
            model.kind == "skydive" && model.api_key_env.is_none(),
            "skydive_oauth requires a dedicated Skydive model without api_key_env"
        );
        // RFC 6749 scope values are space-separated, nonempty ASCII
        // tokens. No quoting or escaping belongs inside a scope token.
        ensure!(
            !auth.issuer.is_empty()
                && auth.issuer.len() <= 2048
                && !auth.issuer.contains(char::is_whitespace)
                && !auth.client_id.is_empty()
                && auth.client_id.len() <= 512
                && auth.client_id.bytes().all(|b| b.is_ascii_graphic())
                && auth.scope.len() <= 2048
                && (auth.scope.is_empty()
                    || auth.scope.split(' ').all(|s| {
                        !s.is_empty()
                            && s.bytes()
                                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
                    })),
            "invalid Skydive OAuth registration"
        );
    }
    if model.kind == "skydive" {
        ensure!(
            model.supports_skydive
                && (!model.skydive_url.is_empty() || !model.skydive_backend_url.is_empty())
                && !model.tools
                && !model.web_search
                && model.input.contains(&Modality::LiveVideo)
                && model.input.contains(&Modality::Text)
                && model.output.contains(&Modality::Text)
                && matches!(model.api, Api::Language(api) if api != LanguageApi::QwenRealtime),
            "skydive requires skydive_url or skydive_backend_url, text input/output and live_video without language tools"
        );
    }
    // Realtime accepts completed recordings, still frames and local function
    // definitions. Server search and reasoning levels have no wire fields.
    if model.api == Api::Language(LanguageApi::QwenRealtime) {
        ensure!(
            !model.web_search && model.efforts.is_empty(),
            "qwen-realtime does not support hosted search or effort"
        );
    }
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
    home: &Path,
    legacy: BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Model>> {
    let builtin: Catalog = serde_json::from_str(include_str!("models.json"))?;
    let custom: Catalog = jsonc::read(home, "models")?;
    let mut providers = builtin.providers;
    for (name, user) in custom.providers {
        let p = providers.entry(name).or_default();
        if let (Some(old), Some(new)) = (&p.base_url, &user.base_url)
            && old.trim_end_matches('/') != new.trim_end_matches('/')
        {
            p.redirected = true;
            p.api_key_env = None;
        }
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
                || fields.contains_key("skydive_backend_url")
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
            model.separate_auth = p.redirected || own_destination;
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

//! A single streaming interface for turn-based model APIs. The network layer
//! knows nothing about desktop state, SQLite or which tools an agent can run.
//! A tool is exposed only after a successful protocol-specific terminal event.
mod content;
mod decode;
mod persistent;
mod realtime;
mod request;
mod retry;
pub mod speech;
mod speed;
mod stream;

use anyhow::{Context, Result, ensure};
pub use content::{Part, UnsupportedModality};
use cyberhand_config::{LanguageApi as Api, Modality, Model, Route};
pub use decode::MAX_CALLS;
pub use realtime::{
    DuplexCheckpoint, DuplexContinuation, DuplexDisconnected, DuplexEvent, DuplexInput,
    DuplexOutput, DuplexRemoval, LiveAudio, LiveBatch, LiveObservation, LiveScreen, Microphone,
    REALTIME_FRAME_BYTES, RealtimeMedia,
};
pub use request::image_url;
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
    redirect::Policy,
};
pub use retry::{Transient, request_diagnostic, request_http_status};
use serde::Serialize;
use serde_json::Value;
pub use speech::Speech;
use std::{collections::VecDeque, net::IpAddr, sync::Arc, time::Duration};
pub use stream::Stream;

pub const MAX_RESPONSE: usize = 2 << 20;

/// A provider explicitly rejected the input size. Callers may shrink the
/// context before resubmitting a turn that has produced no side effects.
/// Never attach the provider body: diagnostics can echo private prompts.
#[derive(Debug)]
pub struct ContextOverflow;

impl std::fmt::Display for ContextOverflow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("model input exceeds the context window or request size limit")
    }
}

impl std::error::Error for ContextOverflow {}

/// An output limit can truncate otherwise valid tool arguments. Only an
/// early cutoff below a known output ceiling is a candidate for recovery.
#[derive(Debug)]
pub struct OutputLimit(pub Usage);

impl std::fmt::Display for OutputLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("model output was truncated")
    }
}

impl std::error::Error for OutputLimit {}

#[derive(Clone, Serialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// IDs are opaque provider values. Their order in the assistant turn,
/// independent of completion order on the host, determines result pairing.
#[derive(Clone, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// A complete assistant turn owns its continuation once, even if it
/// requested many tools. Never print or persist opaque reasoning blocks.
#[derive(Default)]
pub struct ToolBatch {
    pub calls: Vec<ToolCall>,
    /// Public citations, separated from function calls and private reasoning.
    pub sources: Vec<String>,
    // A provider can serve a different tier than the one requested.
    // The run takes this once for its receipt, before retaining a turn.
    reported_tier: Option<String>,
    reasoning: Vec<Value>,
    reasoning_text: String,
    // Responses persistent continuations include interleaved clock,
    // reasoning, text and tool items. Preserve their order in memory.
    // Like encrypted reasoning these never enter a journal or report.
    response_items: Vec<Value>,
}

struct Turn {
    batch: ToolBatch,
    text: String,
    outputs: Vec<String>,
    bytes: usize,
}

/// A complete assistant turn and its results, a notification, or a user
/// message. Sharing the turn allows an interactive session to retain a
/// bounded prefix without copying tool bodies or holding onto audio.
#[derive(Clone)]
pub struct Exchange {
    turn: Option<Arc<Turn>>,
    // Explicit user input received during this group belongs after all
    // results, even when a provider represents each result separately.
    input: Vec<Arc<Part>>,
}

impl Exchange {
    pub fn new(mut batch: ToolBatch, text: String, outputs: Vec<String>) -> Result<Self> {
        ensure!(
            outputs.len() == batch.calls.len().max(1),
            "tool result count mismatch"
        );
        // Citation URLs have already been reported separately. They are
        // never serialized as part of a native tool continuation.
        batch.sources = Vec::new();
        // Computing this once also bounds the work of a later budget
        // check, even with many opaque provider continuation blocks.
        let bytes = outputs.iter().map(String::len).sum::<usize>()
            + text.len()
            + batch.reasoning_text.len()
            + batch
                .response_items
                .iter()
                .map(|v| v.to_string().len())
                .sum::<usize>()
            + batch
                .reasoning
                .iter()
                .map(|v| v.to_string().len())
                .sum::<usize>()
            + batch
                .calls
                .iter()
                .map(|c| c.id.len() + c.name.len() + c.arguments.len())
                .sum::<usize>();
        Ok(Self {
            turn: Some(Arc::new(Turn {
                batch,
                text,
                outputs,
                bytes,
            })),
            input: vec![],
        })
    }

    /// Sibling deployments can understand the same tool call IDs and
    /// results without accepting each other's signed or encrypted state.
    /// Project only the public exchange on an actual model change. Leave
    /// the original Arc intact for a retained prefix or a title request
    /// still being serialized for the model that produced it.
    pub fn forget_model_state(&mut self) {
        let Some(turn) = &self.turn else { return };
        let batch = &turn.batch;
        if batch.reasoning.is_empty()
            && batch.reasoning_text.is_empty()
            && batch.response_items.is_empty()
        {
            return;
        }
        // The original passed the same result-count check. Reusing the
        // constructor also updates the token estimate without re-counting
        // the discarded continuation. Explicit user input stays in place.
        self.turn = Self::new(
            ToolBatch {
                calls: batch.calls.clone(),
                ..Default::default()
            },
            turn.text.clone(),
            turn.outputs.clone(),
        )
        .expect("existing call/result pairs")
        .turn;
    }

    pub fn user(input: Vec<Arc<Part>>) -> Self {
        Self { turn: None, input }
    }

    /// Retain the original user message at this boundary on every retry
    /// and later inference. Ordinary observations belong in Prompt instead.
    pub fn with_input(mut self, input: &[Arc<Part>]) -> Self {
        self.input = input.to_vec();
        self
    }

    pub fn output_bytes(&self) -> usize {
        self.turn
            .as_ref()
            .map_or(0, |turn| turn.outputs.iter().map(String::len).sum())
    }

    pub fn output_count(&self) -> usize {
        self.turn.as_ref().map_or(0, |turn| turn.outputs.len())
    }

    /// Estimated payload bytes for a native turn, excluding user input
    /// and allocator overhead. This is independent of the wire protocol.
    pub fn byte_len(&self) -> usize {
        self.turn.as_ref().map_or(0, |turn| turn.bytes)
    }

    /// Use the same estimate for live and retained native messages.
    pub fn estimated_tokens(&self) -> u64 {
        (self.byte_len() as u64).div_ceil(4)
            + 24 * self.output_count() as u64
            + if self.input.is_empty() {
                0
            } else {
                8 + self
                    .input
                    .iter()
                    .map(|part| part.estimated_tokens())
                    .sum::<u64>()
            }
    }
}

pub enum Observation<'a> {
    Text(&'a str),
    Jpeg(&'a [u8]),
    /// Ordered native file results and current runtime status. The model
    /// client does not retain these after the inference request.
    Parts(&'a [std::sync::Arc<Part>]),
}

pub struct Prompt<'a> {
    pub instructions: &'a str,
    pub user: &'a str,
    /// Ordered messages preceding the active request. Keep their original
    /// boundaries so appending a request cannot rewrite an earlier message.
    pub history: &'a [Exchange],
    pub exchanges: &'a VecDeque<Exchange>,
    pub observation: Option<Observation<'a>>,
    pub tools: &'a [Tool],
}

/// Counts as reported by the provider. Input includes cached input.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    /// Cache creation is included in input_tokens and may have a separate price.
    #[serde(skip_serializing_if = "zero")]
    pub cache_write_tokens: u64,
    /// Only explicitly metered server tools. Neither citations nor function
    /// calls tell us how many searches the provider actually performed.
    #[serde(skip_serializing_if = "zero")]
    pub web_search_requests: u64,
    #[serde(skip_serializing_if = "zero")]
    pub web_fetch_requests: u64,
}

// Omit optional counters when the provider has no usage to report.
fn zero(count: &u64) -> bool {
    *count == 0
}

impl Usage {
    pub fn add(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        self.web_search_requests = self
            .web_search_requests
            .saturating_add(other.web_search_requests);
        self.web_fetch_requests = self
            .web_fetch_requests
            .saturating_add(other.web_fetch_requests);
    }
}

pub enum Event {
    Text(String),
    Done { batch: ToolBatch, usage: Usage },
}

/// One immutable destination per execution. A failed video negotiation
/// cannot redirect observations to an HTTP image endpoint.
pub struct Client {
    http: reqwest::Client,
    local: bool,
    title_effort_off: bool,
    endpoint: Url,
    headers: HeaderMap,
    session_header: Option<HeaderName>,
    api: Api,
    model: String,
    // Normal inference and optional speech have separate destinations for
    // their results, even when both use the same multimodal deployment.
    audio_output: bool,
    // Only an explicitly enabled, task-scoped client receives live screen frames.
    // File inputs, speech, summaries and other clients never inherit it.
    supports_live_video: bool,
    supports_live_audio: bool,
    live_audio_output: bool,
    screen_request: Option<realtime::ScreenRequest>,
    effort: Option<String>,
    // Keep tiers out of the immutable authentication headers. A running
    // conversation can change speed without changing its destination.
    speeds: Vec<String>,
    speed: Option<String>,
    supports_persistent: bool,
    persistent: Option<Arc<persistent::Budget>>,
    max_tokens: Option<u32>,
    context_window: Option<u64>,
    // Fixed for one user request. Tool-free summaries and stop reports never
    // inherit user attachments or server-side tools.
    parts: Vec<Arc<Part>>,
    search: bool,
}

fn endpoint(model: &Model, api: Api, route: Route) -> Result<(Url, bool)> {
    let mut suffix = None;
    let raw = match route {
        Route::Skydive => &model.skydive_url,
        Route::LiveJpeg => &model.jpeg_stream_url,
        _ if !model.image_url.is_empty() => &model.image_url,
        _ => {
            suffix = Some(match api {
                Api::QwenRealtime => return realtime::endpoint(model),
                Api::OpenaiCompletions => "chat/completions",
                Api::OpenaiResponses => "responses",
                Api::AnthropicMessages => "v1/messages",
            });
            &model.base_url
        }
    };
    destination(raw, suffix, route == Route::LiveJpeg)
}

fn destination(raw: &str, suffix: Option<&str>, websocket: bool) -> Result<(Url, bool)> {
    let mut url = Url::parse(raw).context("missing or invalid endpoint for the selected mode")?;
    let host = url.host_str().context("endpoint needs a host")?;
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "endpoint must not contain credentials, query or fragment"
    );
    let local = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|a| a.is_loopback());
    let scheme = if websocket { "ws" } else { "http" };
    ensure!(
        url.scheme() == format!("{scheme}s") || (local && url.scheme() == scheme),
        "model endpoint requires {scheme}s outside loopback"
    );
    if let Some(path) = suffix {
        let base = url.path().trim_end_matches('/');
        // Anthropic and ElevenLabs own the version in their routes. A gateway
        // shared with an OpenAI-compatible model may already supply it.
        // Match whole segments so custom prefixes and unversioned routes survive.
        let path = if base.ends_with("/v1") {
            path.strip_prefix("v1/").unwrap_or(path)
        } else {
            path
        };
        url.set_path(&format!("{base}/{path}"));
    }
    Ok((url, local))
}

/// DeepSeek exposes retrieval and speech under the same tools directory.
/// Keep routing independent of the credentials and transport policy for each
/// service. In particular, a search request never needs a speech profile.
#[derive(Clone, Copy)]
pub enum DeepSeekTool {
    Search,
    Fetch,
    Asr,
    Tts,
}

impl DeepSeekTool {
    /// Append the operation to a validated base URL without changing its origin.
    /// A compatible retrieval service supplies its own tools directory, while
    /// a speech gateway supplies the API base shared with its language models.
    pub fn set_path(self, url: &mut Url) {
        let (operation, gateway_suffix) = match self {
            Self::Search => ("search", ""),
            Self::Fetch => ("fetch", ""),
            Self::Asr => ("asr", "/tools"),
            Self::Tts => ("tts", "/tools"),
        };
        let base = url.path().trim_end_matches('/');
        // Only the documented roots on the official host identify this layout.
        // A provider name, a similar domain or an arbitrary prefix cannot.
        if url.host_str() == Some("api.deepseek.com") && matches!(base, "" | "/v1" | "/v1/tools") {
            url.set_path(&format!("/v1/tools/{operation}"));
        } else {
            url.set_path(&format!("{base}{gateway_suffix}/{operation}"));
        }
    }
}

// The picker, tool schema and transport must agree on an address and
// protocol before a user selection or a desktop side effect. Resolving
// these fields needs neither a key nor a network client.
struct ResolvedRoute {
    api: Api,
    endpoint: Url,
    local: bool,
    session_header: Option<HeaderName>,
}

impl ResolvedRoute {
    fn new(model: &Model, route: Route, effort: Option<&str>) -> Result<Self> {
        let api = model.language_api()?;
        let (endpoint, local) = endpoint(model, api, route)?;
        ensure!(
            api != Api::QwenRealtime || effort.is_none(),
            "qwen-realtime does not accept effort"
        );
        ensure!(
            !matches!(route, Route::LiveJpeg | Route::Skydive) || effort.is_none(),
            "Skydive and Realtime JPEG do not accept effort, omit the effort setting or use HTTP vision"
        );
        ensure!(
            effort.is_none_or(|level| model.efforts.iter().any(|e| e == level)),
            "unsupported model effort"
        );
        Client::validate_speed(model, route, None)?;
        let session_header = model
            .session_header
            .as_deref()
            .map(|s| HeaderName::from_bytes(s.as_bytes()))
            .transpose()?;
        if let Some(name) = &session_header {
            ensure!(
                name.as_str().starts_with("x-") && name.as_str() != "x-api-key",
                "session_header must be a custom X- header distinct from X-Api-Key"
            );
        }
        Ok(Self {
            api,
            endpoint,
            local,
            session_header,
        })
    }
}

impl Client {
    fn transport(local: bool) -> Result<reqwest::Client> {
        // Never retry a potentially delivered action or follow a redirect
        // carrying a screen image. Keep a local relay off system proxies.
        let mut http = reqwest::Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(20))
            // A long deadline need not leave a broken stream hanging for
            // a day. Live streams refresh the idle bound on each read.
            .read_timeout(Duration::from_secs(600))
            .timeout(Duration::from_secs(120));
        if local {
            http = http.no_proxy();
        }
        Ok(http.build()?)
    }

    /// Validate connection settings offline. Desktop callers must also
    /// use Model::route to check the modalities for their input mode.
    pub fn validate_route(model: &Model, route: Route, effort: Option<&str>) -> Result<()> {
        ResolvedRoute::new(model, route, effort).map(|_| ())
    }

    /// Use a model's configured interface for text, tools and optional JPEG input.
    pub fn new(model: &Model, effort: Option<&str>, key: Option<&str>) -> Result<Self> {
        Self::for_route(model, Route::Single, effort, key)
    }

    pub fn for_route(
        model: &Model,
        route: Route,
        effort: Option<&str>,
        key: Option<&str>,
    ) -> Result<Self> {
        let ResolvedRoute {
            api,
            endpoint,
            local,
            session_header,
        } = ResolvedRoute::new(model, route, effort)?;
        let live = matches!(route, Route::LiveJpeg | Route::Skydive);
        let mut headers = HeaderMap::new();
        let anthropic = api == Api::AnthropicMessages && !live;
        if anthropic {
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        if let Some(key) = key {
            let (name, mut value) = if anthropic {
                ("x-api-key", HeaderValue::from_str(key)?)
            } else {
                (
                    "authorization",
                    HeaderValue::from_str(&format!("Bearer {key}"))?,
                )
            };
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        Ok(Self {
            http: Self::transport(local)?,
            local,
            title_effort_off: model
                .efforts
                .iter()
                .any(|s| s == cyberhand_config::EFFORT_NONE),
            endpoint,
            headers,
            session_header,
            api,
            model: model.id.clone(),
            audio_output: model.output.contains(&Modality::Audio),
            supports_live_video: model.supports_input(Modality::LiveVideo),
            supports_live_audio: model.supports_input(Modality::LiveAudio),
            live_audio_output: model.output.contains(&Modality::LiveAudio),
            screen_request: None,
            effort: effort.map(str::to_owned),
            speeds: if live || api == Api::QwenRealtime {
                Vec::new()
            } else {
                model.speeds.clone()
            },
            speed: model.default_speed.clone(),
            supports_persistent: model.supports_persistent && api == Api::OpenaiResponses,
            persistent: None,
            max_tokens: model.max_tokens,
            context_window: model.context_window,
            parts: Vec::new(),
            search: false,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Construct one turn-scoped model client. The caller may validate parts
    /// first to report input errors before reading credentials.
    pub fn for_agent(
        model: &Model,
        effort: Option<&str>,
        key: Option<&str>,
        parts: Vec<Part>,
        search: bool,
    ) -> Result<Self> {
        Part::validate(&parts, model)?;
        let mut client = Self::new(model, effort, key)?;
        client.search = search;
        client.parts = parts.into_iter().map(Arc::new).collect();
        Ok(client)
    }

    /// Continue an admitted HTTP request on a compatible deployment. The
    /// host checks model capabilities. Compare the resolved destination
    /// and credential bytes here, without exposing headers in diagnostics.
    /// A new connection or identity may never inherit a private tool trace.
    pub fn continuation(
        &self,
        model: &Model,
        effort: Option<&str>,
        key: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            self.screen_request.is_none() && self.api != Api::QwenRealtime,
            "live connections keep their original model"
        );
        let mut next = Self::new(model, effort, key)?;
        ensure!(
            self.api == next.api
                && self.endpoint == next.endpoint
                && self.session_header == next.session_header
                && self.headers == next.headers,
            "a different model destination requires a new request"
        );
        ensure!(
            !self.persistent() || next.supports_persistent,
            "incompatible reasoning mode"
        );
        // Preserve the original budget, HTTP pool and shared media. Switching
        // effort cannot reset the deadline or duplicate a large attachment.
        next.persistent.clone_from(&self.persistent);
        next.http = self.http.clone();
        next.parts.clone_from(&self.parts);
        next.search = model.web_search;
        Ok(next)
    }

    /// Opt one newly created lead-agent client into persistent reasoning.
    /// Tool-free summaries and closing reports keep the ordinary level.
    /// Do not reuse this client for a different user request.
    pub fn enable_persistent(&mut self) -> Result<()> {
        ensure!(
            self.supports_persistent,
            "model does not support persistent reasoning"
        );
        self.persistent
            .get_or_insert_with(|| Arc::new(persistent::Budget::new()));
        Ok(())
    }

    pub fn persistent(&self) -> bool {
        self.persistent.is_some()
    }

    /// The host races the entire run against this deadline so cancellation
    /// releases active tools as well as the model connection. Ordinary
    /// clients allocate no timer and retain their existing turn limit.
    pub async fn persistent_expired(&self) {
        match &self.persistent {
            Some(budget) => budget.expired().await,
            None => std::future::pending().await,
        }
    }

    /// Share explicitly selected parts with conversation history without
    /// cloning large binary buffers or retaining unrelated attachments.
    pub fn input(&self) -> &[Arc<Part>] {
        &self.parts
    }

    /// Budget the pinned message separately from per-turn observations.
    pub fn content_tokens(&self) -> u64 {
        self.parts.iter().map(|part| part.estimated_tokens()).sum()
    }
    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }
    pub fn api(&self) -> Api {
        self.api
    }
    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }
    pub fn context_window(&self) -> Option<u64> {
        self.context_window
    }
    pub fn max_tokens(&self) -> Option<u32> {
        self.max_tokens
            .or((self.api == Api::AnthropicMessages).then_some(8192))
    }

    /// WebSocket and HTTP handshakes use the same task identity. This is
    /// always the application's own task ID, never an outer agent session.
    pub fn headers(&self, session: &str) -> Result<HeaderMap> {
        let mut headers = self.headers.clone();
        self.speed_headers(&mut headers);
        if let Some(name) = &self.session_header {
            headers.insert(name, HeaderValue::from_str(session)?);
        }
        Ok(headers)
    }

    async fn post(
        &self,
        session: &str,
        payload: Value,
        budget: Option<&persistent::Budget>,
    ) -> Result<reqwest::Response> {
        let mut request = self
            .http
            .post(self.endpoint.clone())
            .headers(self.headers(session)?)
            .json(&payload);
        drop(payload);
        if let Some(budget) = budget {
            request = request.timeout(budget.remaining()?);
        }
        let response = request.send().await.map_err(retry::transport)?;
        retry::check_status(response).await
    }

    /// Prepare one independent metadata turn after the primary request
    /// succeeded. The returned future owns only its wire payload and route.
    /// A desktop host may run it on a longer-lived executor, so never reuse
    /// a pooled connection tied to the main request's short-lived reactor.
    pub fn title_request(
        &self,
        session: &str,
        prompt: &Prompt<'_>,
    ) -> Result<impl Future<Output = Result<(String, Usage)>> + Send + use<>> {
        let mut headers = self.headers(session)?;
        headers
            .entry(reqwest::header::CONTENT_TYPE)
            .or_insert(HeaderValue::from_static("application/json"));
        let endpoint = self.endpoint.clone();
        let local = self.local;
        let api = self.api;
        // A rush of short conversations cannot fill an unbounded blocking
        // queue with large prompt snapshots. If both encoders are busy the
        // caller retains the local subject. A cancelled encoder releases its
        // slot only once its actual CPU work and buffers have gone away.
        static ENCODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = ENCODERS.try_acquire()?;
        let encode = self.title_body(prompt)?;
        Ok(async move {
            let body = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                encode()
            })
            .await??;
            let request = Self::transport(local)?
                .post(endpoint)
                .headers(headers)
                .timeout(Duration::from_secs(12))
                .body(body);
            let response = retry::check_status(request.send().await?).await?;
            let mut stream = Stream::with_decoder(decode::Decoder::new(api), response).await?;
            let mut title = String::new();
            loop {
                match stream.next().await? {
                    Event::Text(delta) => {
                        ensure!(title.len() + delta.len() <= 512, "oversized model title");
                        title.push_str(&delta);
                    }
                    Event::Done { batch, usage } => {
                        ensure!(batch.calls.is_empty(), "unexpected tool call in title");
                        return Ok((title.trim().to_owned(), usage));
                    }
                }
            }
        })
    }

    /// Small request/response signaling messages share the same endpoint
    /// protections and body limit as ordinary inference.
    pub async fn signal(&self, session: &str, payload: Value) -> Result<Value> {
        stream::body(self.post(session, payload, None).await?).await
    }

    pub async fn stream(&self, session: &str, prompt: &Prompt<'_>) -> Result<Stream> {
        self.stream_with_limit(session, prompt, None).await
    }

    /// A per-request budget can lower, but never raise, the configured
    /// provider ceiling. The same model and authenticated route are used.
    pub async fn stream_with_limit(
        &self,
        session: &str,
        prompt: &Prompt<'_>,
        limit: Option<u32>,
    ) -> Result<Stream> {
        let limit = match (self.max_tokens(), limit) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        ensure!(limit != Some(0), "empty output budget");
        if self.api == Api::QwenRealtime {
            // Keep the TLS handshake and live buffer replay state out of
            // every HTTP inference and nested checkpoint future.
            return Box::pin(realtime::turn(self, session, prompt, limit)).await;
        }
        let budget = self
            .persistent
            .as_ref()
            .filter(|_| !prompt.tools.is_empty());
        let response = self
            .post(
                session,
                self.payload(prompt, limit)?,
                budget.map(Arc::as_ref),
            )
            .await?;
        let mut decoder = decode::Decoder::new(self.api);
        decoder.persistent = budget.cloned();
        Stream::with_decoder(decoder, response).await
    }
}

//! A turn-based agent loop independent of the CLI, desktop and session store.
//! The host owns tools, observation policy and cancellation. Dropping the run
//! future cancels inference, including a summary in progress.
pub mod compact;
mod schedule;

pub use schedule::schedule;

use anyhow::{Context as _, Result, ensure};
use compact::{Budget, Transcript};
use cyberhand_model_api::{
    Client, ContextOverflow, Event, Exchange, Observation, OutputLimit, Part, Prompt, Tool,
    ToolCall, Transient, Usage,
};
use std::{collections::VecDeque, sync::Arc, time::Duration};

/// A replay-safe description of a complete turn or tool exchange. The host
/// chooses its stable log position and strips sensitive arguments and
/// private results before handing the description to the summarizer.
pub struct Record {
    pub id: u64,
    pub text: String,
    /// Explicit user input following the description or the live tool
    /// results. Only include content eligible for replay and summarization.
    pub input: Vec<Arc<Part>>,
    /// Optional, in-memory continuation from the same provider and session.
    /// The summarizer always uses the description and explicit input above.
    pub replay: Option<Exchange>,
    /// A complete, single-delivery version of a queued update or the
    /// ordered user input following a batch of tool results. The
    /// host can put file bodies at their exact positions without making
    /// them part of history. Empty means use the durable form immediately.
    pub immediate: Vec<Arc<Part>>,
}

impl Record {
    pub fn new(id: u64, text: impl Into<String>) -> Self {
        Self {
            id,
            text: text.into(),
            input: vec![],
            replay: None,
            immediate: vec![],
        }
    }

    fn input_tokens(&self) -> u64 {
        if self.input.is_empty() {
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

/// Only the latest summary and its retained suffix participate in a new
/// run. A caller can reconstruct these from any append-only store.
#[derive(Default)]
pub struct History {
    pub goal: Option<String>,
    pub summary: String,
    pub records: VecDeque<Record>,
    /// A host-selected example belongs to inference, never to the records
    /// being summarized. It cannot become a turn or a retention boundary.
    pub reference: Option<Reference>,
}

pub struct Reference {
    /// None places the example before even the goal and checkpoint.
    pub before: Option<u64>,
    pub input: Vec<Arc<Part>>,
}

pub enum HistoryItem<'a> {
    Goal(&'a str),
    Summary(&'a str),
    Record(&'a Record),
    Reference(&'a [Arc<Part>]),
}

impl History {
    /// Keep request/response and duplex replay in the same order. When
    /// the anchor is the upcoming request, emit after all prior events.
    pub fn visit(&self, mut emit: impl FnMut(HistoryItem<'_>)) {
        let mut pending = self.reference.as_ref();
        if let Some(reference) = pending.take_if(|r| r.before.is_none()) {
            emit(HistoryItem::Reference(&reference.input));
        }
        if let Some(goal) = &self.goal {
            emit(HistoryItem::Goal(goal));
        }
        if !self.summary.is_empty() {
            emit(HistoryItem::Summary(&self.summary));
        }
        for record in &self.records {
            if let Some(reference) = pending.take_if(|r| r.before <= Some(record.id)) {
                emit(HistoryItem::Reference(&reference.input));
            }
            emit(HistoryItem::Record(record));
        }
        if let Some(reference) = pending {
            emit(HistoryItem::Reference(&reference.input));
        }
    }
}

/// The active request stays verbatim even when a single long turn spans
/// a checkpoint. Ephemeral local context is excluded from summary requests.
pub struct Context {
    pub instructions: String,
    /// The model client carries the full ordered input. This record selects
    /// only the portion of that input needed to summarize a split turn.
    pub request: Record,
    pub local_context: String,
    pub tools: Vec<Tool>,
    pub history: History,
}

/// A complete change to the request sent at the next inference boundary.
/// Clients may own protocol-specific continuations, so only the host can
/// decide whether existing turns can be reused with the selected profile.
pub struct Inference {
    /// The host's catalog key can differ from the wire model ID.
    pub profile: String,
    pub client: Client,
    pub instructions: String,
    pub tools: Vec<Tool>,
}

/// The current observation lives for one inference request. A retry takes
/// a new observation, never a stale frame from before compaction.
pub enum View {
    None,
    Text(String),
    Jpeg(Arc<Vec<u8>>),
    Parts(Vec<Arc<Part>>),
}

/// Estimate one current image using the same allowance for preflight and
/// request sizing. Exact token counts depend on the model and resolution.
pub const JPEG_TOKENS: u64 = 1200;

impl View {
    // All transient updates travel in the final observation. This keeps
    // the provider's preceding message boundaries stable when those files
    // expire. The normal desktop path does not allocate a second image.
    fn after(self, updates: &[Arc<Part>]) -> Self {
        if updates.is_empty() {
            return self;
        }
        let mut parts = updates.to_vec();
        match self {
            Self::None => {}
            Self::Text(text) => parts.push(Arc::new(Part::Text { text })),
            Self::Jpeg(bytes) => parts.push(Arc::new(Part::Image {
                mime: "image/jpeg".into(),
                data: Arc::unwrap_or_clone(bytes),
            })),
            Self::Parts(rest) => parts.extend(rest),
        }
        Self::Parts(parts)
    }

    fn observation(&self) -> Option<Observation<'_>> {
        match self {
            Self::None => None,
            Self::Text(text) => Some(Observation::Text(text)),
            Self::Jpeg(image) => Some(Observation::Jpeg(image)),
            Self::Parts(parts) => Some(Observation::Parts(parts)),
        }
    }

    fn tokens(&self) -> u64 {
        match self {
            Self::None => 0,
            Self::Text(text) => estimate(text),
            Self::Jpeg(_) => JPEG_TOKENS,
            Self::Parts(parts) => parts.iter().map(|p| p.estimated_tokens()).sum(),
        }
    }
}

/// The host validates the trigger and admits it only at a turn boundary.
/// A supplied checkpoint must never be sent to a second model for rewriting.
pub enum Compact {
    Default,
    Focus(String),
    Summary(String),
}

/// Return one result per call in model order, or a single feedback string
/// for a line protocol. Only an entirely ephemeral batch may be one-shot.
pub enum Step<T> {
    Finish(T),
    Compact(Compact),
    Continue {
        outputs: Vec<String>,
        record: Record,
        one_shot: bool,
    },
}

/// Commit the boundary and the summary together. A missing first retained
/// ID means the entire supplied suffix was folded into this checkpoint.
pub struct Checkpoint<'a> {
    pub summary: &'a str,
    pub first_kept_id: Option<u64>,
    pub includes_current_turn: bool,
    pub tokens_before: u64,
    pub reason: &'static str,
    pub usage: Usage,
}

/// Request-local capacity and cumulative usage are separate. A compaction
/// frees context without undoing the tokens billed for the discarded prefix.
pub struct TurnInfo {
    pub available: u64,
    /// Estimated active context before the host provides this observation.
    /// Previous screenshots and status text expire with their request.
    pub context_tokens: u64,
    pub usage: Usage,
}

/// The most recent inference and the run's cumulative billing are different
/// quantities. Backends without input accounting use the preflight estimate.
#[derive(Clone, Copy, Default, Debug)]
pub struct Progress<'a> {
    /// The most recent response's tier, not an aggregate or a requested speed.
    pub reported_tier: Option<&'a str>,
    pub context_tokens: u64,
    pub estimated: bool,
    pub usage: Usage,
    pub compactions: usize,
    pub retries: usize,
}

/// The loop never overlaps host callbacks. A host can use [schedule] in
/// respond to run independent tools on the same executor, without spawning
/// detached tasks that could survive cancellation.
#[allow(async_fn_in_trait)]
pub trait Runtime {
    type Output;

    fn check(&self) -> Result<()> {
        Ok(())
    }

    /// A notification for the host UI only. It must never alter the
    /// conversation or enter the prefix sent on the next attempt.
    fn retrying(&self, _attempt: usize, _delay: Duration) {}

    /// A real checkpoint has work to do. Skip no-op compactions to
    /// avoid a misleading status change on every budget check.
    fn compacting(&self) {}

    /// Receipts live outside the model context. Observers may display
    /// them without invalidating an otherwise reusable prompt prefix.
    fn progress(&mut self, _progress: Progress<'_>) {}

    /// The provider has accepted the first complete prompt. A host can
    /// reuse its stable prefix for out-of-band metadata (e.g. a title).
    /// Never fire on a failed attempt or advance transcript state here.
    fn first_response(&mut self, _client: &Client, _session: &str, _prompt: &Prompt<'_>) {}

    /// No request or tool is in flight here. Keep existing model and
    /// prompt by default, including for standalone execution and children.
    fn reconfigure(&mut self, _client: &Client) -> Option<Inference> {
        None
    }

    /// Only called after the next request, pending inputs and observation
    /// fit the new budget. A declined candidate must leave the host's
    /// current prompt, running profile and billing attribution untouched.
    /// The UI can replace its selection or start recording while we
    /// construct the next prompt. Give it one last atomic commit point.
    fn activate_inference(&mut self, _next: &Inference, _usage: Usage) -> bool {
        true
    }

    /// An editor may request a checkpoint while inference or a tool is in
    /// flight. Consume it at a boundary before accepting the next updates.
    fn take_compaction(&mut self) -> Option<Compact> {
        None
    }

    /// Reserve space before a potentially expensive observation. A host
    /// can return ContextOverflow if even a minimal view cannot fit.
    fn observation_reserve(&self) -> u64 {
        0
    }

    async fn observe(&mut self, _turn: TurnInfo) -> Result<View> {
        Ok(View::None)
    }

    /// Deliver durable asynchronous messages between turns. Unlike a frame
    /// or a transient status, a worker report must survive the next request
    /// and participate in the same chronological checkpoint as tool results.
    async fn updates(&mut self) -> Result<Vec<Record>> {
        Ok(Vec::new())
    }

    /// Only protocols that execute incremental text should consume deltas.
    /// Returning true keeps protocol text out of assistant history. The
    /// default treats it as delivered, even on a late context overflow.
    async fn consume_delta(&mut self, _text: &str) -> Result<bool> {
        Ok(false)
    }

    /// A buffering protocol can explicitly distinguish an unfinished
    /// fragment from a dispatched action. Once any delta has effects the
    /// whole attempt is final. Callback errors are always non-replayable.
    fn delta_committed(&self) -> bool {
        true
    }

    /// Invoked only on successful provider completion. Plain text has no
    /// inherent execution authority. A host may return it as a final answer.
    async fn respond(
        &mut self,
        text: &str,
        calls: &[ToolCall],
        usage: Usage,
    ) -> Result<Step<Self::Output>>;

    /// A failed commit leaves the previous projection intact.
    fn checkpoint(&mut self, checkpoint: Checkpoint<'_>) -> Result<()>;

    /// Report an empty history explicitly so the host can advise the model
    /// without inventing an exchange or repeating a successful tool call.
    fn compacted(&mut self, _changed: bool) {}

    /// Delivered only after the provider validates the entire response.
    fn citations(&mut self, _sources: &[String]) {}

    /// Optionally retain a complete turn across requests in the same
    /// conversation. The exchange excludes observations and user media.
    /// A one-shot receipt never reaches this callback.
    fn remember(&mut self, _id: u64, _exchange: &Exchange) {}
}

#[derive(Default)]
pub struct Stats {
    /// Last completed inference on the active deployment and speed.
    /// A missing receipt must not inherit a previous turn's tier.
    pub reported_tier: Option<String>,
    pub usage: Usage,
    pub compactions: usize,
    pub retries: usize,
}

/// The budget belongs to a single inference. A summary chunk and the
/// next action decision each start fresh. A provider minimum longer than
/// one minute is returned to the caller instead of retrying too early.
#[derive(Default)]
struct Retries(usize);

impl Retries {
    fn delay(&self, error: &anyhow::Error) -> Option<Duration> {
        let transient = error.downcast_ref::<Transient>()?;
        self.backoff(transient.retry_after.unwrap_or_default())
    }

    // A short connection hiccup should not cost seconds. Spread longer
    // outages across clients, but never shorten a server's Retry-After.
    fn backoff(&self, minimum: Duration) -> Option<Duration> {
        let backoff = match self.0 {
            0..=2 => Duration::ZERO,
            3..=8 => Duration::from_millis(fastrand::u64(900..=1100) << (self.0 - 3)),
            9 => Duration::from_secs(60),
            _ => return None,
        };
        let delay = backoff.max(minimum);
        (delay <= Duration::from_secs(60)).then_some(delay)
    }

    async fn wait<R: compact::Store>(
        &mut self,
        error: &anyhow::Error,
        runtime: &mut R,
        stats: &mut Stats,
    ) -> Result<bool> {
        let Some(delay) = self.delay(error) else {
            return Ok(false);
        };
        runtime.check()?;
        self.0 += 1;
        runtime.retrying(self.0, delay);
        // Dropping the owner cancels this timer along with the request.
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        runtime.check()?;
        stats.retries += 1;
        Ok(true)
    }
}

#[test]
fn retry_budget_counts_retries_after_the_initial_attempt() {
    for (i, seconds) in [0, 0, 0, 1, 2, 4, 8, 16, 32, 60].into_iter().enumerate() {
        let retry = Retries(i);
        let wait = retry.backoff(Duration::ZERO).unwrap().as_millis();
        assert!((900 * seconds..=1100 * seconds).contains(&wait));
        assert_eq!(
            retry.backoff(Duration::from_secs(60)),
            Some(Duration::from_secs(60))
        );
        assert!(retry.backoff(Duration::from_secs(61)).is_none());
    }
    assert!(Retries(10).backoff(Duration::ZERO).is_none());
}

/// Approximate text only when the provider has not measured it yet. UTF-8
/// bytes give non-ASCII text more weight than an English character count.
pub fn estimate(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

/// Stream a strictly text-only response over the same authenticated route.
/// This path never exposes a tool to the host, including on line protocols.
pub async fn complete_text(
    client: &Client,
    session: &str,
    instructions: &str,
    user: &str,
    max_bytes: usize,
    usage: &mut Usage,
) -> Result<String> {
    complete(client, session, instructions, user, &[], max_bytes, usage).await
}

// Checkpoints may need a spoken instruction from the archived prefix.
// Stop reports never provide this input. Neither path inherits the
// client's active attachments, observations, tools or hosted search.
async fn complete(
    client: &Client,
    session: &str,
    instructions: &str,
    user: &str,
    history: &[Exchange],
    max_bytes: usize,
    usage: &mut Usage,
) -> Result<String> {
    let request = Prompt {
        instructions,
        user,
        history,
        exchanges: &VecDeque::new(),
        observation: None,
        tools: &[],
    };
    let budget = Budget::new(client);
    let input = estimate(instructions)
        + estimate(user)
        + 16
        + history.iter().map(Exchange::estimated_tokens).sum::<u64>();
    let limit = budget
        .output_limit(input)?
        .unwrap_or(u32::MAX)
        .min(budget.summary_limit());
    let mut stream = client
        .stream_with_limit(session, &request, Some(limit))
        .await?;
    let mut text = String::new();
    loop {
        let event = stream.next().await.inspect_err(|error| {
            if let Some(limit) = error.downcast_ref::<OutputLimit>() {
                usage.add(limit.0);
            }
        })?;
        match event {
            Event::Text(delta) => {
                ensure!(
                    text.len() + delta.len() <= max_bytes,
                    "text-only response too long"
                );
                text.push_str(&delta);
            }
            Event::Done {
                batch,
                usage: total,
            } => {
                usage.add(total);
                ensure!(
                    batch.calls.is_empty(),
                    "unexpected tool in text-only response"
                );
                ensure!(!text.trim().is_empty(), "empty text-only response");
                return Ok(text);
            }
        }
    }
}

/// One run owns one logical user request. Each successful turn can append
/// exactly one complete exchange before re-entering model inference.
pub async fn run<R: Runtime>(
    client: &Client,
    session: &str,
    context: Context,
    runtime: &mut R,
    stats: &mut Stats,
) -> Result<R::Output> {
    let Context {
        mut instructions,
        request,
        local_context,
        mut tools,
        history,
    } = context;
    let original = client;
    let mut replacement: Option<Box<Client>> = None;
    let mut budget = Budget::new(client);
    let fixed_tokens = |client: &Client, instructions: &str, tools: &[Tool]| -> Result<u64> {
        Ok(estimate(instructions)
            + estimate(&serde_json::to_string(tools)?)
            + client.content_tokens()
            + 32)
    };
    let fixed = fixed_tokens(client, &instructions, &tools)?;
    let mut transcript = Transcript::new(
        history,
        request,
        local_context,
        fixed,
        client.content_tokens() > 0,
    );
    let mut recovering = false;
    let mut retries = Retries::default();
    let mut measured_view = 0;
    let mut first = true;
    loop {
        runtime.check()?;
        let client = replacement.as_deref().unwrap_or(original);
        if !recovering
            && transcript.can_checkpoint()
            && let Some(mode) = runtime.take_compaction()
        {
            let changed = transcript
                .compact(
                    client,
                    session,
                    runtime,
                    stats,
                    &budget,
                    compact::Trigger::Manual(mode),
                )
                .await?;
            runtime.compacted(changed);
        }
        // New guidance can itself fill the context. Include it in the
        // preflight estimate, but keep it out of the prefix being folded.
        let mut after_checkpoint = false;
        loop {
            let updates = runtime.updates().await?;
            let drained = after_checkpoint && updates.is_empty();
            for record in updates {
                let exchange =
                    Exchange::new(Default::default(), String::new(), vec![record.text.clone()])?;
                runtime.remember(record.id, &exchange);
                transcript.push_update(exchange, record);
            }
            // Both file admission and summarization may suspend for a
            // long time. Sample the latest choice after each wait, even
            // when the checkpoint produced no new messages. Never split
            // an in-flight response or replay a tool to change the model.
            let current = replacement.as_deref().unwrap_or(original);
            if let Some(next) = runtime.reconfigure(current) {
                let next_budget = Budget::new(&next.client);
                let fixed = fixed_tokens(&next.client, &next.instructions, &next.tools)?;
                let projected = transcript
                    .projected(fixed, measured_view)
                    .saturating_add(runtime.observation_reserve())
                    .saturating_add(next.client.live_screen_tokens());
                if (next_budget.threshold() >= budget.threshold()
                    || projected <= next_budget.threshold())
                    && runtime.activate_inference(&next, stats.usage)
                {
                    let model_changed = current.model() != next.client.model();
                    if model_changed || current.speed() != next.client.speed() {
                        stats.reported_tier = None;
                    }
                    transcript.reprice(fixed, model_changed);
                    if model_changed {
                        measured_view = 0;
                    }
                    budget = next_budget;
                    instructions = next.instructions;
                    tools = next.tools;
                    replacement = Some(Box::new(next.client));
                }
            }
            let client = replacement.as_deref().unwrap_or(original);
            if drained
                || recovering
                || (transcript.pressure() <= budget.threshold()
                    && transcript
                        .estimated()
                        .saturating_add(runtime.observation_reserve())
                        .saturating_add(client.live_screen_tokens())
                        <= budget.threshold())
            {
                break;
            }
            // A summary may take longer than a background task. Drain
            // completions and user guidance again before the next view.
            // Only a successful cut can open another admission boundary.
            if !transcript
                .compact(
                    client,
                    session,
                    runtime,
                    stats,
                    &budget,
                    compact::Trigger::Threshold,
                )
                .await?
            {
                break;
            }
            runtime.check()?;
            after_checkpoint = true;
        }
        runtime.check()?;
        let client = replacement.as_deref().unwrap_or(original);
        let available = budget
            .threshold()
            .saturating_sub(transcript.estimated())
            .saturating_sub(client.live_screen_tokens());
        // A provider count includes the previous observation. Replace it
        // when describing the next turn, but keep the full measurement for
        // conservative compaction and output limits. A checkpoint resets
        // the measurement, leaving the local projection as the lower bound.
        let turn = TurnInfo {
            available,
            context_tokens: transcript
                .estimated()
                .max(transcript.pressure().saturating_sub(measured_view)),
            usage: stats.usage,
        };
        let view = match runtime.observe(turn).await {
            Ok(view) => view,
            Err(error) if error.is::<ContextOverflow>() && !recovering => {
                if transcript
                    .compact(
                        client,
                        session,
                        runtime,
                        stats,
                        &budget,
                        compact::Trigger::Overflow,
                    )
                    .await?
                {
                    recovering = true;
                    continue;
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        runtime.check()?;
        // Transcript already prices the pending corrections. The host
        // observation is the only additional charge for this attempt.
        let view_tokens = view.tokens();
        let view = view.after(transcript.immediate());
        let input = transcript
            .estimated()
            .saturating_add(view_tokens)
            .saturating_add(client.live_screen_tokens());
        // The previous measurement includes an observation which may have
        // expired. Never let it crowd out the entire new response.
        let limit =
            budget.output_limit(input.max(transcript.pressure().min(budget.threshold())))?;
        let prompt = Prompt {
            instructions: &instructions,
            user: transcript.user(),
            history: transcript.history(),
            exchanges: transcript.exchanges(),
            observation: view.observation(),
            tools: &tools,
        };
        let mut consumed = false;
        let response = async {
            let mut stream = client.stream_with_limit(session, &prompt, limit).await?;
            let mut text = String::new();
            loop {
                match stream.next().await? {
                    Event::Text(delta) => {
                        // Even a failed callback may have partially delivered
                        // an action. A host error must never authorize replay.
                        if runtime
                            .consume_delta(&delta)
                            .await
                            .inspect_err(|_| consumed = true)?
                        {
                            consumed |= runtime.delta_committed();
                        } else {
                            text.push_str(&delta);
                        }
                    }
                    Event::Done { batch, usage } => {
                        return Ok::<_, anyhow::Error>((text, batch, usage));
                    }
                }
            }
        }
        .await;
        if first && response.is_ok() {
            runtime.check()?;
            runtime.first_response(client, session, &prompt);
            first = false;
        }
        drop(view);
        let (text, mut batch, usage) = match response {
            Ok(response) => response,
            Err(error) => {
                // A line protocol may already have delivered a gesture.
                // Otherwise discard partial output, take a fresh view and
                // retain all completed exchanges and pending user input.
                if !consumed && retries.wait(&error, runtime, stats).await? {
                    continue;
                }
                let truncated = error.downcast_ref::<OutputLimit>().is_some_and(|e| {
                    stats.usage.add(e.0);
                    budget.early_cutoff(client, e.0)
                });
                if consumed || recovering || !(error.is::<ContextOverflow>() || truncated) {
                    return Err(error);
                }
                // Only the inference request is retried. The last successful
                // tool result stays in context and is never executed again.
                runtime.check()?;
                if !transcript
                    .compact(
                        client,
                        session,
                        runtime,
                        stats,
                        &budget,
                        compact::Trigger::Overflow,
                    )
                    .await?
                {
                    return Err(error).context("no earlier context available to compact");
                }
                recovering = true;
                continue;
            }
        };
        recovering = false;
        retries = Retries::default();
        transcript.acknowledged();
        stats.usage.add(usage);
        runtime.check()?;
        stats.reported_tier = client.take_reported_tier(&mut batch);
        runtime.progress(Progress {
            reported_tier: stats.reported_tier.as_deref(),
            context_tokens: if usage.input_tokens == 0 {
                input
            } else {
                usage.input_tokens
            }
            .saturating_add(usage.output_tokens),
            estimated: usage.input_tokens == 0,
            usage: stats.usage,
            compactions: stats.compactions,
            retries: stats.retries,
        });
        runtime.citations(&batch.sources);
        let step = runtime.respond(&text, &batch.calls, usage).await?;
        match step {
            Step::Finish(result) => return Ok(result),
            Step::Compact(mode) => {
                ensure!(batch.calls.len() == 1, "compact requires a separate turn");
                // This control call is consumed locally. Replaying its raw
                // arguments would duplicate the checkpoint it just installed.
                let changed = transcript
                    .compact(
                        client,
                        session,
                        runtime,
                        stats,
                        &budget,
                        compact::Trigger::Manual(mode),
                    )
                    .await?;
                runtime.compacted(changed);
            }
            Step::Continue {
                outputs,
                record,
                one_shot,
            } => {
                let exchange = Exchange::new(batch, text, outputs)?;
                if !one_shot {
                    runtime.remember(record.id, &exchange);
                }
                // Missing usage leaves the prior measurement in effect.
                // A retry never installs its discarded view here.
                if usage.input_tokens != 0 {
                    measured_view = view_tokens;
                }
                transcript.push(exchange, record, usage, one_shot);
            }
        }
    }
}

//! Service tiers affect admission and price, independently of reasoning.
//! Never retry with a different tier after a provider rejects a request.
use super::{Api, Client, HeaderMap, HeaderValue, Model, Route};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl super::ToolBatch {
    // A stream can set the tier on its initial, usage or terminal event.
    // Missing fields in subsequent deltas do not retract an earlier
    // observation. Keep a bounded identifier, never a provider message.
    pub(super) fn observe_tier(&mut self, value: &Value) {
        if let Some(tier) = value.as_str()
            && tier.len() <= 64
            && (tier == "default" || Model::valid_speed(tier))
            && self.reported_tier.as_deref() != Some(tier)
        {
            self.reported_tier = Some(tier.to_owned());
        }
    }
}

impl Client {
    /// Return the wire identifier actually reported for this turn. Only
    /// known protocol IDs and explicitly configured gateway IDs belong on
    /// user-visible surfaces. Absence is not confirmation of the request.
    pub fn take_reported_tier(&self, batch: &mut super::ToolBatch) -> Option<String> {
        batch.reported_tier.take().filter(|tier| {
            matches!(
                tier.as_str(),
                "auto"
                    | "default"
                    | "standard"
                    | "priority"
                    | "fast"
                    | "ultrafast"
                    | "flex"
                    | "scale"
            ) || self.speeds.contains(tier)
        })
    }

    /// Desktop capability discovery runs without credentials. Exclude a
    /// live-only route if it cannot carry the configured HTTP service tier.
    pub fn validate_speed(model: &Model, route: Route, speed: Option<&str>) -> Result<()> {
        if model.resolve_speed(speed)?.is_some() {
            ensure!(
                model.language_api()? != Api::QwenRealtime
                    && !matches!(route, Route::LiveJpeg | Route::Skydive),
                "speed requires an HTTP model route"
            );
        }
        Ok(())
    }

    /// Override the deployment's optional default. Every new client,
    /// including continuations, starts with its own model's selection.
    pub fn with_speed(mut self, requested: Option<&str>) -> Result<Self> {
        if let Some(speed) = requested {
            ensure!(
                !self.speeds.is_empty(),
                "no speeds declared for this model route"
            );
            ensure!(
                self.speeds.iter().any(|s| s == speed),
                "unsupported speed for {} (available: {})",
                self.model,
                self.speeds.join(", ")
            );
            self.speed = Some(speed.to_owned());
        }
        Ok(self)
    }

    pub fn speed(&self) -> Option<&str> {
        self.speed.as_deref()
    }

    pub(super) fn speed_headers(&self, headers: &mut HeaderMap) {
        // Messages still uses the 2023-06-01 API in this client. Its fast
        // mode requires the beta header, but standard traffic must not opt in.
        if self.api == Api::AnthropicMessages && self.speed() == Some("fast") {
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static("fast-mode-2026-02-01"),
            );
        }
    }
}

pub(super) fn apply(api: Api, speed: &str, body: &mut Value) {
    match api {
        Api::OpenaiCompletions | Api::OpenaiResponses => {
            // "default" on the wire means standard processing, while
            // omitting service_tier lets the project decide. Compatible
            // endpoints can declare their own literal tier names.
            body["service_tier"] = json!(match speed {
                "fast" => "priority",
                "standard" => "default",
                other => other,
            });
        }
        Api::AnthropicMessages => body["speed"] = json!(speed),
        Api::QwenRealtime => unreachable!("live routes reject HTTP service tiers"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Prompt;
    use std::collections::VecDeque;

    #[test]
    fn provider_receipts_are_scoped_to_one_response_and_never_echo_untrusted_text() -> Result<()> {
        let model: Model = serde_json::from_value(json!({
            "id":"test","api":"openai-responses","base_url":"https://example.test",
            "type":"chat","tools":true,"input":["text"],"output":["text"],
            "speeds":["fast","on_demand"]
        }))?;
        let client = Client::new(&model, None, None)?.with_speed(Some("fast"))?;
        for (api, data, wire) in [
            (
                Api::OpenaiCompletions,
                json!({"service_tier":"default",
                "choices":[{"finish_reason":"stop","message":{"content":"ok"}}]}),
                "default",
            ),
            (
                Api::OpenaiResponses,
                json!({"service_tier":"on_demand","status":"completed",
                "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}),
                "on_demand",
            ),
            (
                Api::AnthropicMessages,
                json!({"stop_reason":"end_turn",
                "content":[{"type":"text","text":"ok"}],"usage":{"speed":"fast","service_tier":"standard"}}),
                "fast",
            ),
        ] {
            let mut decoder = crate::decode::Decoder::new(api);
            decoder.consume(data, false)?;
            let Some(crate::Event::Done { mut batch, .. }) = decoder.queue.pop_back() else {
                anyhow::bail!("missing completed turn")
            };
            assert_eq!(client.take_reported_tier(&mut batch).as_deref(), Some(wire));
            assert!(client.take_reported_tier(&mut batch).is_none());
        }
        let mut batch = crate::ToolBatch::default();
        for raw in [
            "unauthorized_gateway_label",
            "https://private.invalid",
            "input\\nmessage",
        ] {
            batch.observe_tier(&json!(raw));
            assert!(client.take_reported_tier(&mut batch).is_none());
        }
        batch.observe_tier(&json!("priority"));
        batch.observe_tier(&Value::Null);
        assert_eq!(
            client.take_reported_tier(&mut batch).as_deref(),
            Some("priority")
        );
        Ok(())
    }

    #[test]
    fn tier_is_explicit_and_switches_without_changing_credentials_or_reasoning() -> Result<()> {
        let prompt = Prompt {
            instructions: "Test",
            user: "Inspect",
            history: &[],
            exchanges: &VecDeque::new(),
            observation: None,
            tools: &[],
        };
        for api in [
            "openai-completions",
            "openai-responses",
            "anthropic-messages",
        ] {
            let mut model: Model = serde_json::from_value(json!({
                "id":"test","api":api,"base_url":"https://example.test",
                "type":"chat","tools":true,"input":["text"],"output":["text"],
                "efforts":["high"],"speeds":["standard","fast","ultrafast","flex","on_demand"]
            }))?;
            let mut client = Client::new(&model, Some("high"), Some("example"))?;
            let baseline = client.payload(&prompt, None)?;
            assert!(baseline.get("service_tier").is_none() && baseline.get("speed").is_none());
            assert!(!client.headers("session")?.contains_key("anthropic-beta"));
            let messages = api == "anthropic-messages";
            for (speed, tier) in [
                ("fast", "priority"),
                ("standard", "default"),
                ("ultrafast", "ultrafast"),
                ("flex", "flex"),
                ("on_demand", "on_demand"),
            ] {
                if messages && !matches!(speed, "fast" | "standard") {
                    continue;
                }
                client = client
                    .continuation(&model, Some("high"), Some("example"))?
                    .with_speed(Some(speed))?;
                let mut expected = baseline.clone();
                if messages {
                    expected["speed"] = json!(speed);
                } else {
                    expected["service_tier"] = json!(tier);
                }
                assert_eq!(client.payload(&prompt, None)?, expected);
                let headers = client.headers("session")?;
                assert_eq!(
                    headers.get("anthropic-beta").map(|v| v.to_str().unwrap()),
                    (messages && speed == "fast").then_some("fast-mode-2026-02-01")
                );
                let title: Value = serde_json::from_slice(&client.title_body(&prompt)?()?)?;
                assert_eq!(title["speed"], expected["speed"]);
                assert_eq!(title["service_tier"], expected["service_tier"]);
            }
            assert!(client.with_speed(Some("other")).is_err());
            model.default_speed = Some("fast".into());
            assert_eq!(Client::new(&model, None, None)?.speed(), Some("fast"));
            assert!(Client::validate_speed(&model, Route::Skydive, None).is_err());
        }
        Ok(())
    }
}

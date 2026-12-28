//! Use the peer's polling loop for standard web assertions. A failed
//! condition has a structured receipt, while transport and ownership
//! failures remain errors. No browser-provided identifier is exposed.
use super::{PlaywrightBrowser, PlaywrightPage, commands::fields, serialized};
use crate::browser::{
    Locator,
    actions::{duration, text},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

/// Result of waiting for a browser assertion. A successful negated
/// assertion also has passed=true. Received values retain the browser's
/// tagged representation so undefined and null stay distinct.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaywrightAssertion {
    pub passed: bool,
    pub timed_out: bool,
    pub message: Option<String>,
    pub received: Option<Value>,
    pub aria_snapshot: Option<String>,
    pub log: Vec<String>,
}

fn excerpt(value: &Value, limit: usize) -> Option<String> {
    value
        .as_str()
        .map(|text| text[..text.floor_char_boundary(text.len().min(limit))].to_owned())
}

impl PlaywrightAssertion {
    pub(super) fn from_reply(reply: &Value) -> Result<Self> {
        let detail = &reply["details"];
        let received = detail["received"]
            .get("value")
            .map(|value| serialized::decode(value, 0))
            .transpose()?;
        let received = received.filter(|v| v.to_string().len() <= 32768);
        let log = reply["log"]
            .as_array()
            .into_iter()
            .flatten()
            .take(12)
            .filter_map(|v| excerpt(v, 512))
            .collect();
        Ok(Self {
            passed: reply["passed"] == true,
            timed_out: detail["timedOut"] == true,
            message: excerpt(&detail["customErrorMessage"], 4096),
            received,
            aria_snapshot: excerpt(&detail["received"]["ariaSnapshot"], 8192),
            log,
        })
    }
}

impl PlaywrightBrowser {
    pub(super) async fn expect_frame(
        &self,
        frame: &str,
        selector: Option<String>,
        p: &Value,
        limit: Duration,
    ) -> Result<PlaywrightAssertion> {
        let expression = text(p, "expression")?;
        let mut args = fields(
            p,
            "expressionArg pseudo expectedText expectedNumber useInnerText",
        );
        args["expression"] = json!(expression);
        args["isNot"] = json!(p["isNot"] == true);
        if let Some(selector) = selector {
            args["selector"] = json!(selector)
        }
        if let Some(value) = p.get("expectedValue") {
            // Plain values come from Rust. The script bridge supplies
            // graph-encoded property values, without live handles.
            let value = if p["_encoded"] == true {
                serialized::encode(value)?
            } else {
                serialized::argument(value)
            };
            args["expectedValue"] = json!({"value":value,"handles":[]});
        } else if expression == "to.be.checked" {
            // The protocol always expects an options object here,
            // including when the default checked state is requested.
            args["expectedValue"] = json!({"value":serialized::argument(&json!({})),"handles":[]});
        }
        let result = self.call(frame, "expect", args, limit).await?;
        PlaywrightAssertion::from_reply(&result)
    }
}

impl PlaywrightPage<'_> {
    /// Wait for a Playwright frame expression such as to.have.count or
    /// to.be.visible. Options use expectedNumber, expectedText, isNot and
    /// a timeout in milliseconds. A missing locator addresses the page.
    pub async fn expect(
        &self,
        target: Option<&Locator>,
        expression: &str,
        options: &Value,
    ) -> Result<PlaywrightAssertion> {
        ensure!(options.is_object(), "expected assertion options");
        let mut params = options.clone();
        params["expression"] = json!(expression);
        params["_encoded"] = json!(false);
        let selector = target.map(|item| self.selector(item)).transpose()?;
        self.browser
            .expect_frame(&self.frame()?, selector, &params, duration(options))
            .await
    }
}

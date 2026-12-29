//! Frame assertions run as cancellable channel work. Each attempt
//! resolves the full frame chain again. The renderer observes a single
//! document, while the connection owns the clock and error envelope.
use super::{
    channel::{Channel, Command, Object, Scope},
    operations::{argument, copy},
    selector, serialized,
};
use crate::browser::{
    Browser, Locator,
    actions::{duration, text},
    aria,
    locator::SelectorSource,
};
use anyhow::{Context, Result, ensure};
use futures_util::future::{AbortRegistration, Abortable};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt, sync::Arc, time::Duration};
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

mod screenshot;
pub(in crate::browser) use screenshot::capture;
pub(super) use screenshot::prepare as screenshot;

// The browser receives only fixed program text here. Locator values,
// templates, property paths and expected object graphs are arguments.
pub(in crate::browser) const QUERY: &str = concat!(
    "function(steps,operation,options,...refs){\n",
    include_str!("../aria.js"),
    "\n",
    include_str!("../aria_template.js"),
    "\n",
    include_str!("expect.js"),
    "\n",
    "return observe(steps,options,refs,(",
    include_str!("../selectors.js"),
    "\n),(",
    include_str!("../argument.js"),
    "\n),(",
    include_str!("../return.js"),
    "\n))\n}"
);

#[derive(Debug)]
pub(super) struct Failure {
    details: Value,
    log: Vec<String>,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            self.details["customErrorMessage"]
                .as_str()
                .unwrap_or("browser assertion failed"),
        )
    }
}
impl std::error::Error for Failure {}
impl Failure {
    pub fn reply(&self, id: Value) -> Value {
        json!({"id":id,"error":{"error":{"name":"ExpectError","message":self.to_string()}},
            "errorDetails":self.details,"log":self.log})
    }
    fn invalid(error: anyhow::Error) -> anyhow::Error {
        Self {
            details: json!({"customErrorMessage":format!("{error:#}")}),
            log: vec![],
        }
        .into()
    }
}

pub(super) fn prepare(peer: &Channel, object: &Object, params: &Value) -> Result<Command> {
    let check = Check::new(peer, object, params).map_err(Failure::invalid)?;
    Ok(Command::Expect(Box::new(check)))
}

pub(super) struct Check {
    browser: Browser,
    handlers: Option<Arc<super::handlers::Handlers>>,
    run: Uuid,
    scope: Scope,
    target: Locator,
    owners: Vec<Locator>,
    engines: Option<Arc<BTreeMap<String, SelectorSource>>>,
    params: Value,
    limit: Duration,
}

impl Check {
    fn new(peer: &Channel, object: &Object, p: &Value) -> Result<Self> {
        let expression = text(p, "expression")?;
        let default = if expression == "to.match.aria" {
            "body"
        } else {
            ":root"
        };
        let path = p
            .get("selector")
            .map(|v| v.as_str().context("expected a selector"))
            .transpose()?
            .unwrap_or(default);
        let mut query = json!({});
        selector::apply(&mut query, path, false)?;
        let ctx = peer.context(&object.scope.context)?;
        selector::attach(&peer.objects[&ctx].data, &mut query)?;
        let engines = query
            .get("_selectorEngines")
            .map(|v| serde_json::from_value(v.clone()).map(Arc::new))
            .transpose()?;
        let owners = query["frames"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Locator::from_value)
            .collect::<Result<_>>()?;
        let target = Locator::from_value(&query["target"])?;
        let mut params = json!({"expression":expression,"isNot":p["isNot"]==true});
        copy(
            p,
            &mut params,
            "expressionArg expectedNumber expectedText useInnerText pseudo",
        );
        if let Some(expected) = p.get("expectedValue") {
            argument(peer, object, expected, &mut params)?;
            ensure!(
                expression == "to.have.property"
                    || params["handles"].as_array().is_none_or(Vec::is_empty),
                "handles require a property assertion"
            );
        }
        if let Some(pseudo) = p.get("pseudo") {
            ensure!(
                matches!(pseudo.as_str(), Some("before" | "after")),
                "invalid pseudo-element"
            );
        }
        Ok(Self {
            browser: peer.browser.view(),
            handlers: peer.handlers.for_page(&object.scope.tab),
            run: peer.run,
            scope: object.scope.clone(),
            target,
            owners,
            engines,
            params,
            limit: duration(p),
        })
    }

    async fn observe(&self, ms: u64) -> Result<Value> {
        if let Some(handlers) = &self.handlers {
            Box::pin(handlers.check(&self.browser)).await?;
        }
        let mut page = self.browser.page(Some(&self.scope.tab))?;
        page.run = Some(self.run);
        page.engines = self.engines.clone();
        let mut visible = true;
        if let Some(id) = &self.scope.frame {
            (page, visible) = page.frame_with_visibility(id).await?;
        }
        for owner in &self.owners {
            let node = page.resolve(owner, "node", &Value::Null).await?;
            if node.get("retry").is_some() {
                return Ok(json!({"missing":true}));
            }
            (page, visible) = page.frame_owner_visibility(&node).await?;
        }
        let mut options = self.params.clone();
        options["frameVisible"] = json!(visible);
        options["timeout"] = json!(ms);
        page.resolve(&self.target, "channel-expect", &options).await
    }

    // Absence has assertion-specific meaning. For example a negative
    // text assertion needs an element, but a hidden one does not.
    fn missing(&self) -> (bool, Option<Value>) {
        let expr = self.params["expression"].as_str().unwrap();
        match expr {
            "to.have.count" => (self.params["expectedNumber"] == 0, Some(json!({"n":0}))),
            _ if expr.ends_with(".array") => (
                self.params["expectedText"]
                    .as_array()
                    .is_none_or(Vec::is_empty),
                Some(json!({"a":[]})),
            ),
            "to.be.hidden" | "to.be.detached" => (true, None),
            "to.be.visible" | "to.be.attached" | "to.be.in.viewport" => (false, None),
            _ => (self.params["isNot"] == true, None),
        }
    }

    fn received(&self, observed: &Value) -> Result<(bool, Value)> {
        let (matches, value) = if observed["missing"] == true {
            self.missing()
        } else {
            (
                observed["matches"]
                    .as_bool()
                    .context("invalid assertion result")?,
                observed
                    .get("received")
                    .map(serialized::encode)
                    .transpose()?,
            )
        };
        let mut result = json!({});
        if let Some(value) = value {
            result["value"] = value
        }
        if let Some(rows) = observed.get("tree").filter(|t| t.is_array()) {
            let raw = aria::render(rows);
            if self.params["expression"] == "to.match.aria" && observed["missing"] != true {
                let suggestion = aria::suggestion(rows);
                result["value"] =
                    json!({"o":[{"k":"raw","v":{"s":raw}},{"k":"regex","v":{"s":suggestion}}]})
            } else if !raw.is_empty() {
                result["ariaSnapshot"] = json!(raw)
            }
        }
        Ok((matches, result))
    }

    pub(super) async fn run(
        &self,
        registration: AbortRegistration,
        reason: &std::sync::OnceLock<String>,
    ) -> Result<Value> {
        let mut log = vec![format!(
            "waiting for {} within {}ms",
            self.params["expression"].as_str().unwrap(),
            self.limit.as_millis()
        )];
        let mut last = None;
        let mut details = match Abortable::new(self.wait(&mut log, &mut last), registration).await {
            Ok(Ok(true)) => return Ok(Value::Null),
            Ok(Ok(false)) => json!({"timedOut":true}),
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                let message = reason.get().map(String::as_str).unwrap_or("cancelled");
                log.push(format!("operation was aborted: {message}"));
                json!({})
            }
        };
        if let Some(value) = last {
            details["received"] = value
        }
        Err(Failure { details, log }.into())
    }

    async fn wait(&self, log: &mut Vec<String>, last: &mut Option<Value>) -> Result<bool> {
        let deadline = (!self.limit.is_zero()).then(|| Instant::now() + self.limit);
        // The assertion may run until cancelled. Bound each independent
        // sample so a suspended frame still yields to the next attempt.
        let remaining_time = || {
            deadline.map_or(Duration::from_secs(30), |end| {
                end.saturating_duration_since(Instant::now())
            })
        };
        let mut delay = Duration::from_millis(25);
        let mut first = true;
        loop {
            let remaining = remaining_time();
            if !first && remaining.is_zero() {
                break;
            }
            // An already true assertion gets a real first observation
            // even if a one millisecond budget cannot cover the IPC.
            let budget = if first {
                remaining.max(Duration::from_secs(1))
            } else {
                remaining
            };
            first = false;
            match timeout(budget, Box::pin(self.observe(budget.as_millis() as u64))).await {
                Ok(Ok(row)) => {
                    let (matches, received) = self.received(&row).map_err(Failure::invalid)?;
                    if matches != (self.params["isNot"] == true) {
                        return Ok(true);
                    }
                    if last.as_ref() != Some(&received) && log.len() < 10 {
                        let message = if let Some(value) = received.get("value") {
                            let data = value.get("s").or_else(|| value.get("n")).unwrap_or(value);
                            format!(
                                "unexpected value {}",
                                data.to_string().chars().take(256).collect::<String>()
                            )
                        } else {
                            "no matching element".to_owned()
                        };
                        log.push(message);
                    }
                    *last = Some(received);
                }
                Ok(Err(e)) => {
                    // A replacement document may arrive between resolving
                    // a frame and reading the element. Invalid locators
                    // and strictness errors must fail without polling.
                    let message = e.root_cause().to_string();
                    if ![
                        "Execution context was destroyed",
                        "Cannot find context with specified id",
                        "frame has no active document",
                        "Document changed during lookup",
                        "Viewport intersection was not delivered",
                    ]
                    .iter()
                    .any(|s| message.contains(s))
                    {
                        return Err(Failure::invalid(e));
                    }
                }
                Err(_) if deadline.is_some() => break,
                Err(_) => {}
            }
            let left = remaining_time();
            if left.is_zero() {
                break;
            }
            sleep(delay.min(left)).await;
            delay = (delay * 2).min(Duration::from_millis(250));
        }
        Ok(false)
    }
}

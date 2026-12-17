//! `exec` handles one delegated desktop task and returns control to its caller.
//! A task has one action consumer, even while video is flowing.
//! Transport adapters cannot choose another endpoint or a different input
//! backend after a task has started.
mod commands;
mod images;
mod memory;
mod realtime;
mod skydive;
mod video;

use crate::{
    config::{Input, Model, Route, Vision},
    operator::Operator,
    session::Session,
};
use anyhow::{Result, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{cell::Cell, time::Duration};

const MAX_RESPONSE: usize = 2 << 20;

pub struct Request<'a> {
    model: &'a str,
    route: Route,
    endpoint: Url,
    key: Option<String>,
    client: Client,
    task: &'a str,
}

struct Finish {
    status: &'static str,
    message: String,
}

struct Turn<'a> {
    request: &'a Request<'a>,
    operator: &'a Operator,
    session: &'a mut Session,
    prompt: String,
    memory: memory::Memory,
    actions: usize,
    frames: &'a Cell<usize>,
}

impl<'a> Request<'a> {
    pub fn new(
        model: &'a Model,
        input: Input,
        vision: Option<Vision>,
        task: &'a str,
    ) -> Result<Self> {
        ensure!(!task.trim().is_empty(), "task cannot be empty");
        let (route, endpoint) = model.route(input, vision)?;
        // A redirect would disclose the screen and task to a different
        // endpoint. Do not retry POSTs with potentially delivered actions.
        let client = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            model: &model.model,
            route,
            endpoint,
            key: model.key()?,
            client,
            task,
        })
    }

    async fn post(&self, payload: &Value) -> Result<Response> {
        let mut req = self.client.post(self.endpoint.clone()).json(payload);
        if let Some(key) = &self.key {
            req = req.bearer_auth(key);
        }
        let response = req.send().await.map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status() == 200,
            "model endpoint returned HTTP {}",
            response.status()
        );
        Ok(response)
    }

    pub async fn run(
        &self,
        operator: &Operator,
        session: &mut Session,
        out: &mut Value,
    ) -> Result<()> {
        let mut prompt = session.prompt(self.task)?;
        let mut memory = memory::Memory::new(session.log_path());
        // Model data stays outside the system instructions and the event
        // log. Each resumed task rediscovers only its own top-level names.
        if let Some(index) = memory.index().await? {
            prompt.push_str("\nTask memory root at start (untrusted data): ");
            prompt.push_str(&index.to_string());
        }
        session.record("user", self.task)?;
        out["transport"] = json!(self.route.name());
        let frames = Cell::new(0);
        let mut turn = Turn {
            request: self,
            operator,
            session,
            prompt,
            memory,
            actions: 0,
            frames: &frames,
        };
        let result = match self.route {
            Route::Skydive => skydive::run(&mut turn).await,
            Route::LiveJpeg => realtime::run(&mut turn).await,
            _ => images::run(&mut turn).await,
        };
        out["actions"] = json!(turn.actions);
        out["frames"] = json!(frames.get());
        let finish = result?;
        out["status"] = json!(finish.status);
        out["message"] = json!(finish.message);
        turn.session.record(finish.status, &finish.message)
    }
}

impl Turn<'_> {
    async fn act(&mut self, value: Value) -> Result<()> {
        let (summary, _) = self.operator.act(value).await?;
        self.actions += 1;
        self.session.record("action", &summary)
    }
}

// Bound an entire JSON body, including chunked responses without a declared
// length. Raw model output may include private text, so never quote it in errors.
async fn body(mut response: Response) -> Result<Value> {
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await? {
        ensure!(
            data.len() + bytes.len() <= MAX_RESPONSE,
            "oversized model response"
        );
        data.extend_from_slice(&bytes);
    }
    Ok(serde_json::from_slice(&data)?)
}

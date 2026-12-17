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
use cyberhand_model_api::{Client, MAX_RESPONSE, Usage};
use serde_json::{Value, json};
use std::{cell::Cell, path::Path};

pub struct Request<'a> {
    route: Route,
    line_actions: bool,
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
    usage: Usage,
    frames: &'a Cell<usize>,
}

impl<'a> Request<'a> {
    pub fn new(
        model: &Model,
        input: Input,
        vision: Option<Vision>,
        effort: Option<&str>,
        home: &Path,
        task: &'a str,
    ) -> Result<Self> {
        ensure!(!task.trim().is_empty(), "task cannot be empty");
        let route = model.route(input, vision)?;
        let client = Client::for_route(model, route, effort, model.key(home)?.as_deref())?;
        Ok(Self {
            route,
            // Realtime and the original complete image_url endpoint stream
            // desktop JSON lines. Provider APIs use native function calls.
            line_actions: route == Route::LiveJpeg || !model.image_url.is_empty(),
            client,
            task,
        })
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
        out["model"] = json!(self.client.model());
        if !matches!(self.route, Route::Skydive | Route::LiveJpeg) {
            out["api"] = json!(self.client.api());
            if let Some(effort) = self.client.effort() {
                out["effort"] = json!(effort);
            }
        }
        let frames = Cell::new(0);
        let mut turn = Turn {
            request: self,
            operator,
            session,
            prompt,
            memory,
            actions: 0,
            usage: Usage::default(),
            frames: &frames,
        };
        let result = match self.route {
            Route::Skydive => skydive::run(&mut turn).await,
            Route::LiveJpeg => realtime::run(&mut turn).await,
            _ => images::run(&mut turn).await,
        };
        out["actions"] = json!(turn.actions);
        out["frames"] = json!(frames.get());
        if turn.usage != Usage::default() {
            out["usage"] = json!(turn.usage);
        }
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

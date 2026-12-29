//! A local SDK connects to an existing server through a JsonPipe. Its
//! nested object IDs belong to the SDK, never to our outer driver. Only
//! explicitly authorized network events terminate at this transport.
use super::{Children, Relay, event, publish, reference, response};
use crate::browser::{
    ConnectOptions, Engine,
    actions::text,
    client::{
        Rpc,
        forward::{Forward, Rules},
    },
    wire::Transport,
};
use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    time::Duration,
};
use tokio::time::{Instant, timeout};

type Worker = Box<dyn FnOnce(String, Relay) -> BoxFuture<'static, Result<()>> + Send>;
pub(super) struct Connection {
    headers: Vec<Value>,
    serve: Worker,
}

impl Connection {
    pub fn publish(self, parent: &str, children: &mut Children, out: &mut Vec<Value>) -> Value {
        let pipe = publish(out, parent, "JsonPipe", json!({}));
        let relay = children.relay();
        children.objects.insert(pipe.clone(), relay.key);
        children.start(relay.key, (self.serve)(pipe.clone(), relay));
        json!({"pipe":reference(&pipe),"headers":self.headers})
    }
}

pub(super) async fn open(message: Value) -> Result<Connection> {
    let p = &message["params"];
    let endpoint = text(p, "endpoint")?;
    let ms = message["metadata"]["timeout"]
        .as_f64()
        .filter(|v| *v > 0.)
        .unwrap_or(30000.)
        .ceil()
        .clamp(1., 300000.);
    let delay = p["slowMo"].as_f64().unwrap_or_default();
    ensure!((0.0..=300000.).contains(&delay), "invalid slowMo");
    let delay = Duration::from_secs_f64(delay / 1000.);
    let network = p["exposeNetwork"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let rules = network.as_deref().map(Rules::parse).transpose()?;
    let duration = Duration::from_millis(ms as u64);
    if !endpoint.starts_with("ws://") && !endpoint.starts_with("wss://") {
        ensure!(rules.is_none(), "exposeNetwork requires a WebSocket");
        let stream = timeout(duration, Rpc::pipe(endpoint)).await??;
        return Ok(Connection {
            headers: Vec::new(),
            serve: worker(stream, None, delay),
        });
    }
    let mut headers = BTreeMap::new();
    if let Some(raw) = p.get("headers") {
        for (name, value) in raw.as_object().context("invalid connection headers")? {
            ensure!(
                headers
                    .insert(
                        name.to_ascii_lowercase(),
                        value.as_str().context("invalid header value")?.to_owned()
                    )
                    .is_none(),
                "duplicate header"
            );
        }
    }
    let target = headers
        .remove("x-playwright-browser")
        .unwrap_or_else(|| "chromium".into());
    let browser = match target.as_str() {
        "android" => Engine::Chromium,
        _ => serde_json::from_value(json!(target))?,
    };
    ensure!(
        target == "android" || browser.family() == target,
        "invalid remote browser"
    );
    let launch_options = if let Some(raw) = headers.remove("x-playwright-launch-options") {
        ensure!(raw.len() <= 16 << 10, "oversized launch options");
        let mut fields: Value = serde_json::from_str(&raw)?;
        let map = fields.as_object_mut().context("expected launch options")?;
        if let Some(all) = map.remove("ignoreAllDefaultArgs")
            && all == true
        {
            map.insert("ignoreDefaultArgs".into(), json!(true));
        }
        // SDK launch messages can carry the local environment and trace
        // destinations. Neither is part of the remote launch grant.
        for key in [
            "handleSIGINT",
            "handleSIGTERM",
            "handleSIGHUP",
            "env",
            "tracesDir",
            "logger",
        ] {
            map.remove(key);
        }
        Some(serde_json::from_value(fields)?)
    } else {
        None
    };
    let options = ConnectOptions {
        browser,
        headers,
        launch_options,
        expose_network: network,
        ..Default::default()
    };
    let (stream, headers) =
        timeout(duration, Rpc::websocket_info(endpoint, &options, &target)).await??;
    let headers = headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|s| json!({"name":name.as_str(),"value":s}))
        })
        .collect();
    Ok(Connection {
        headers,
        serve: worker(stream, rules, delay),
    })
}

fn worker(mut remote: impl Transport, rules: Option<Rules>, delay: Duration) -> Worker {
    Box::new(move |pipe, mut relay| {
        Box::pin(async move {
            let result = drive(&mut remote, &mut relay, &pipe, rules, delay).await;
            let _ = timeout(Duration::from_millis(500), remote.close()).await;
            let params = if result.is_err() {
                json!({"reason":"remote browser disconnected"})
            } else {
                json!({})
            };
            relay.send(event(&pipe, "closed", params)).await?;
            relay.send(event(&pipe, "__dispose__", json!({}))).await?;
            result
        })
    })
}

async fn drive(
    remote: &mut impl Transport,
    relay: &mut Relay,
    pipe: &str,
    mut rules: Option<Rules>,
    delay: Duration,
) -> Result<()> {
    let mut channel = None;
    let mut pending = HashSet::new();
    let mut delayed = VecDeque::<(Instant, Value)>::new();
    loop {
        let outgoing = tokio::select! {
            input=relay.receive()=>{
                let Some(message)=input? else { return Ok(()) };
                let method=text(&message,"method")?;
                if method=="__abort__"{continue}
                let id=message["id"].clone();
                if method=="close" {
                    relay.send(response(id,Ok(Value::Null))).await?;
                    return Ok(())
                }
                ensure!(method=="send","unknown JsonPipe method");
                remote.send(message["params"]["message"].clone()).await?;
                remote.flush().await?;
                relay.send(response(id,Ok(Value::Null))).await?;
                continue
            }
            _=async{tokio::time::sleep_until(delayed.front().unwrap().0).await},if !delayed.is_empty()=>{
                let (_,packet)=delayed.pop_front().unwrap();
                relay.send(packet).await?;
                continue
            }
            packet=Forward::next(&mut channel),if pending.len()<256=>Some(packet),
            input=remote.receive(), if delayed.len()<128=>{
                let Some(message)=input? else {return Ok(())};
                if pending.remove(&message["id"]){continue}
                let method=message["method"].as_str();
                if method==Some("__create__") && message["params"]["type"]=="SocksSupport"
                    && let Some(allowed)=rules.take() {
                    let guid=text(&message["params"],"guid")?.to_owned();
                    channel=Some(Box::new(Forward::channel(String::new(),guid,allowed)));
                }
                if matches!(method,Some("socksRequested"|"socksData"|"socksClosed")) {
                    channel.as_mut().context("server requested ungranted forwarding")?.incoming(&message)?
                } else {
                    let packet=event(pipe,"message",json!({"message":message}));
                    if delay.is_zero(){relay.send(packet).await?}
                    else {delayed.push_back((Instant::now()+delay,packet));}
                    continue
                }
            }
        };
        if let Some(packet) = outgoing {
            ensure!(pending.len() < 512, "too many pending network messages");
            pending.insert(packet["id"].clone());
            remote.send(packet).await?;
            remote.flush().await?;
        }
    }
}

//! A raw peer exercises the server boundary without a client validator.
//! It may send stale capabilities or invent option fields, but never
//! obtains native IDs or a second connection's object table.
use super::*;
use crate::browser::wire::Transport;
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Peer = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(peer: &mut Peer, guid: &str, method: &str, params: Value) -> Result<()> {
    peer.send(json!({"id":1,"guid":guid,"method":method,"params":params}))
        .await?;
    peer.flush().await
}
async fn reply(peer: &mut Peer) -> Result<Value> {
    timeout(Duration::from_secs(10), async {
        while let Some(mut message) = peer.receive().await? {
            if message["id"] == 1 {
                if let Some(error) = message.get("error") {
                    anyhow::bail!("{error}")
                }
                return Ok(message["result"].take());
            }
        }
        anyhow::bail!("connection closed")
    })
    .await?
}
async fn new_page(url: &str) -> Result<(Peer, String)> {
    let (mut peer, _) = connect_async(url).await?;
    send(
        &mut peer,
        "",
        "initialize",
        json!({"sdkLanguage":"javascript"}),
    )
    .await?;
    let browser = loop {
        let msg = peer.receive().await?.context("no browser initialized")?;
        if msg["params"]["type"] == "Browser" {
            break msg["params"]["guid"].as_str().unwrap().to_owned();
        }
    };
    reply(&mut peer).await?;
    send(&mut peer, &browser, "newContext", json!({})).await?;
    let context = reply(&mut peer).await?["context"]["guid"]
        .as_str()
        .unwrap()
        .to_owned();
    send(&mut peer, &context, "newPage", json!({})).await?;
    let frame = loop {
        let msg = peer.receive().await?.context("no frame")?;
        if msg["params"]["type"] == "Frame" {
            break msg["params"]["guid"].as_str().unwrap().to_owned();
        }
    };
    reply(&mut peer).await?;
    Ok((peer, frame))
}

#[tokio::test]
#[ignore = "needs an installed Chromium browser"]
async fn private_peers_never_publish_targets_to_siblings_or_host() -> Result<()> {
    let mut owner = Browser::launch(Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(Into::into),
        ..Default::default()
    })
    .await?;
    let url = owner.bind_isolated(ServerOptions::default()).await?;
    let ((mut first, a), (mut second, b)) = tokio::try_join!(new_page(&url), new_page(&url))?;
    assert_eq!(owner.tabs().len(), 1);
    let hidden = owner.wire.state(|s| {
        s.targets
            .iter()
            .find(|t| s.guest_contexts.contains(&t.info.context))
            .unwrap()
            .info
            .id
            .clone()
    });
    assert!(owner.page(Some(&hidden)).is_err());
    assert!(owner.realm_data(&hidden).is_null());
    assert!(
        owner
            .execute(json!({"action":"events","tab":hidden,"after":0}))
            .await
            .is_err()
    );
    send(&mut second, &a, "title", json!({})).await?;
    assert!(reply(&mut second).await.is_err());
    send(
        &mut second,
        &b,
        "setInputFiles",
        json!({"localPaths":["file"],"selector":"input"}),
    )
    .await?;
    assert!(reply(&mut second).await.is_err());
    send(
        &mut first,
        &a,
        "waitForSelector",
        json!({"selector":"#never","strict":true}),
    )
    .await?;
    Transport::send(
        &mut first,
        json!({"guid":a,"method":"__abort__","params":{"id":1}}),
    )
    .await?;
    Transport::flush(&mut first).await?;
    assert!(
        reply(&mut first)
            .await
            .unwrap_err()
            .to_string()
            .contains("AbortError")
    );
    drop(first);
    send(&mut second, &b, "title", json!({"tab":owner.selected()})).await?;
    assert_eq!(reply(&mut second).await?["value"], "");
    send(
        &mut second,
        &b,
        "waitForSelector",
        json!({"selector":"#never"}),
    )
    .await?;
    timeout(Duration::from_secs(5), owner.unbind()).await??;
    assert!(owner.wire.state(|s| s.guest_contexts.is_empty()));
    assert_eq!(owner.tabs().len(), 1);
    assert!(owner.connected());
    owner.close().await
}

#[tokio::test]
async fn pipe_preserves_incomplete_frames_when_interrupted() -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let (read, mut write) = tokio::io::duplex(128);
    let mut peer = transport::Pipe::new(read);
    write.write_all(b"{\"x\":").await?;
    assert!(futures_util::poll!(Box::pin(peer.receive())).is_pending());
    write.write_all(b"12}\0{}\0").await?;
    assert_eq!(peer.receive().await?, Some(json!({"x":12})));
    assert_eq!(peer.receive().await?, Some(json!({})));
    Ok(())
}

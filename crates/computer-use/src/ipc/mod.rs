//! Local request/reply transport. A connection accepts one outstanding action.
//! The protocol carries no commands for a shell, executable paths, model
//! settings, screenshot destinations or environment updates.
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(target_os = "linux")]
pub use native::x11_display;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;

use crate::{Action, Computer, Request, Response, annotation, connected::Connection};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{path::Path, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    task::{JoinSet, LocalSet},
    time::timeout,
};

const MAGIC: [u8; 4] = *b"CHU1";
// Keep the management framing stable so an upgraded client can still
// retire an older daemon. Desktop actions require an explicit agreement
// on stop configuration, final receipts and connection termination.
const STOP_PROTOCOL: u32 = 1;
pub const MAX_REQUEST: usize = 512 * 1024;
const MAX_INFO: usize = 16 * 1024 * 1024;
pub(crate) const MAX_JPEG: usize = 64 * 1024 * 1024;
const MAX_CLIENTS: usize = 32;
// Short-lived connections can still query or stop a service whose normal
// slots are occupied by idle bridges. They cannot submit desktop actions.
const CONTROL_SLOTS: usize = 2;
const CONNECT: Duration = Duration::from_secs(3);
const TRANSFER: Duration = Duration::from_secs(10);
const ACTION: Duration = Duration::from_secs(120);

fn key(home: &Path, scope: &str, channel: &str) -> String {
    // Discovery is stable across CLI processes. The name is not a secret.
    let mut digest = Sha256::new();
    digest.update(home.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(scope);
    // The empty channel retains the standalone desktop service address.
    // Application names are hashed, never used as native paths. The
    // separate prefix also prevents protocol confusion with the daemon.
    if !channel.is_empty() {
        digest.update([0]);
        digest.update(channel);
        return format!("app-{:x}", digest.finalize());
    }
    format!("{:x}", digest.finalize())
}

/// An application-specific, local-only channel with the same peer checks
/// as the desktop service. This type provides transport only. Applications
/// supply their own bounded framing, request policy and timeouts.
pub struct LocalListener(native::Listener);

impl LocalListener {
    // A browser client expects a native pipe path. Give it only the
    // endpoint, retaining the same server ACL and peer authentication.
    #[cfg(windows)]
    pub(crate) fn pipe_address(&self) -> &str {
        self.0.address()
    }

    #[cfg(windows)]
    pub(crate) async fn accept_pipe(
        &mut self,
    ) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        self.0.accept().await
    }

    /// Bind one named channel for this home, login and desktop. Use a
    /// nonempty application name. An existing listener is never replaced.
    pub fn bind(home: &Path, channel: &str) -> Result<Self> {
        ensure!(
            home.is_absolute() && !channel.is_empty(),
            "invalid local endpoint"
        );
        Ok(Self(native::Listener::bind(home, channel)?))
    }

    /// Wait for the next authenticated local client.
    pub async fn accept(
        &mut self,
    ) -> Result<impl AsyncRead + AsyncWrite + Unpin + Send + 'static + use<>> {
        self.0.accept().await
    }

    /// Authenticate the server before returning the stream. None means
    /// no matching server. A busy or unverifiable server is never treated
    /// as absent. Connecting does not start a service or create files.
    pub async fn connect(
        home: &Path,
        channel: &str,
    ) -> Result<Option<impl AsyncRead + AsyncWrite + Unpin + Send + 'static + use<>>> {
        ensure!(
            home.is_absolute() && !channel.is_empty(),
            "invalid local endpoint"
        );
        timeout(CONNECT, native::connect(home, channel)).await?
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "request",
    rename_all = "lowercase",
    deny_unknown_fields
)]
enum Call {
    Status,
    Stop,
    KeepCursor,
    HideAnnotations,
    ManageAnnotations(annotation::Management),
    Use(Box<Request>),
    // Descriptors refer to edits in this single request. Only the byte
    // payload follows the JSON frame. Paths never reach the service.
    Images {
        request: Box<Request>,
        parts: Vec<(usize, usize)>,
    },
}

fn prepare_call(call: Call) -> Result<(Call, Vec<Vec<u8>>)> {
    let Call::Use(mut request) = call else {
        return Ok((call, Vec::new()));
    };
    let mut parts = Vec::new();
    let mut images = Vec::new();
    let mut total = 0;
    if let Action::Annotate(edits) = &mut request.action {
        for (index, edit) in edits.iter_mut().enumerate() {
            if let Some(picture) = edit.data.take() {
                ensure!(edit.kind == annotation::Kind::Image, "data requires image");
                let bytes = picture.into_bytes()?;
                total += bytes.len();
                ensure!(
                    total <= annotation::MAX_BYTES,
                    "annotation images exceed 8 MiB per batch"
                );
                parts.push((index, bytes.len()));
                images.push(bytes);
            }
        }
    }
    let call = if parts.is_empty() {
        Call::Use(request)
    } else {
        Call::Images { request, parts }
    };
    Ok((call, images))
}

// Serialize into the final wire buffer. Reserve space for the header first
// so large accessibility trees and text actions never need a second copy.
// The response's binary JPEG stays in its original allocation.
fn frame(value: &impl Serialize, jpeg: Option<usize>) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(384);
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&[0; 4]);
    if let Some(size) = jpeg {
        ensure!(size <= MAX_JPEG, "desktop result exceeds transport limit");
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
    }
    let header = bytes.len();
    serde_json::to_writer(&mut bytes, value)?;
    let size = bytes.len() - header;
    if jpeg.is_some() {
        ensure!(size <= MAX_INFO, "desktop result exceeds transport limit");
    } else {
        ensure!(size <= MAX_REQUEST, "desktop request too large");
    }
    bytes[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    Ok(bytes)
}

// Keep the socket bounded to exactly this field even when the allocator
// rounds up capacity. read_buf fills spare capacity without clearing a
// multi-megabyte image first, and exposes only bytes actually received.
async fn payload(stream: &mut (impl AsyncRead + Unpin), size: usize) -> Result<Vec<u8>> {
    let mut input = stream.take(size as u64);
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        ensure!(
            input.read_buf(&mut bytes).await? != 0,
            "truncated desktop payload"
        );
    }
    Ok(bytes)
}

async fn receive_call(stream: &mut (impl AsyncRead + Unpin)) -> Result<Call> {
    // An idle, established connection blocks on the kernel. Apply the deadline
    // only after the first byte arrives, including partial length headers.
    let mut header = [0u8; 8];
    stream.read_exact(&mut header[..1]).await?;
    timeout(TRANSFER, async {
        stream.read_exact(&mut header[1..]).await?;
        ensure!(header[..4] == MAGIC, "incompatible desktop protocol");
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        ensure!((1..=MAX_REQUEST).contains(&len), "invalid request length");
        let bytes = payload(stream, len).await?;
        let call = serde_json::from_slice(&bytes)?;
        let Call::Images { mut request, parts } = call else {
            return Ok(call);
        };
        let Action::Annotate(edits) = &mut request.action else {
            anyhow::bail!("image payload requires annotations")
        };
        ensure!(
            (1..=256).contains(&edits.len()) && !parts.is_empty() && parts.len() <= edits.len(),
            "invalid image count"
        );
        let mut remaining = annotation::MAX_BYTES;
        for (index, len) in parts {
            let edit = edits.get_mut(index).context("invalid image index")?;
            ensure!(
                edit.kind == annotation::Kind::Image
                    && edit.data.is_none()
                    && (1..=remaining).contains(&len),
                "invalid image descriptor"
            );
            remaining -= len;
            edit.data = Some(annotation::Picture::new(payload(stream, len).await?)?);
        }
        Ok(Call::Use(request))
    })
    .await
    .context("partial IPC request timed out")?
}

async fn reply(stream: &mut (impl AsyncWrite + Unpin), response: &Response) -> Result<()> {
    let jpeg = response.jpeg.as_deref().unwrap_or_default();
    stream
        .write_all(&frame(&response.info, Some(jpeg.len()))?)
        .await?;
    // Do not turn a screenshot into Base64 just to transfer it locally.
    if !jpeg.is_empty() {
        stream.write_all(jpeg).await?;
    }
    stream.flush().await?;
    Ok(())
}

async fn receive_reply(stream: &mut (impl AsyncRead + Unpin)) -> Result<Response> {
    let mut header = [0; 12];
    stream.read_exact(&mut header).await?;
    ensure!(header[..4] == MAGIC, "incompatible desktop protocol");
    let meta = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
    ensure!(
        (1..=MAX_INFO).contains(&meta) && size <= MAX_JPEG,
        "invalid response length"
    );
    let info = serde_json::from_slice(&payload(stream, meta).await?)?;
    let jpeg = if size > 0 {
        Some(payload(stream, size).await?)
    } else {
        None
    };
    Ok(Response { info, jpeg })
}

/// A persistent client for other Rust applications. A failed or cancelled
/// exchange, or a user stop, ends the connection. Never replay an action
/// on a fresh socket.
pub struct Client {
    pipe: Option<native::Pipe>,
    pid: u32,
    control_only: bool,
    compatible: bool,
    supports_cursor: bool,
    supports_annotations: bool,
}

/// Idle interactive connections may receive a final stop receipt even
/// when their owner has no new command to submit.
pub enum Next<T> {
    Input(T),
    End(Response),
}

impl Client {
    /// Only an absent endpoint returns None. A full service still accepts
    /// short-lived management clients. Check [Client::can_execute] before
    /// waiting for interactive input on a newly established connection.
    pub async fn connect(home: &Path) -> Result<Option<Self>> {
        ensure!(
            home.is_absolute(),
            "desktop state directory must be absolute"
        );
        timeout(CONNECT, async {
            let Some(pipe) = native::connect(home, "").await? else {
                return Ok(None);
            };
            let mut client = Self {
                pipe: Some(pipe),
                pid: 0,
                control_only: false,
                compatible: false,
                supports_cursor: false,
                supports_annotations: false,
            };
            let response = client.exchange(Call::Status).await?;
            ensure!(
                response.info["running"] == true,
                "desktop service unavailable"
            );
            client.pid = response.info["pid"]
                .as_u64()
                .context("missing desktop service pid")?
                .try_into()?;
            client.control_only = response.info["control_only"] == true;
            client.compatible = response.info["stop_protocol"] == STOP_PROTOCOL;
            client.supports_cursor = response.info["keep_cursor"] == true;
            client.supports_annotations = response.info["annotations"] == true;
            Ok(Some(client))
        })
        .await
        .context("desktop service connection timed out")?
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Local eligibility, without a network probe. Cancellation and user
    /// stops close the pipe. Rejection before sending leaves it reusable.
    pub fn can_execute(&self) -> bool {
        self.compatible && !self.control_only && self.pipe.is_some()
    }

    /// Check the negotiated stop semantics independently of service load.
    /// An older daemon can still answer status and shutdown requests.
    pub fn check_compatibility(&self) -> Result<()> {
        ensure!(
            self.compatible,
            "incompatible desktop stop protocol. Run 'cyberhand use daemon stop' then 'cyberhand use daemon start'"
        );
        Ok(())
    }

    async fn exchange(&mut self, call: Call) -> Result<Response> {
        let (call, images) = prepare_call(call)?;
        let bytes = frame(&call, None)?;
        drop(call);
        let mut pipe = self.pipe.take().context("desktop connection closed")?;
        let response = timeout(ACTION + TRANSFER, async {
            pipe.write_all(&bytes).await?;
            drop(bytes);
            for image in images {
                pipe.write_all(&image).await?;
            }
            pipe.flush().await?;
            receive_reply(&mut pipe).await
        })
        .await
        .context("IPC exchange timed out")??;
        // Return the final receipt normally, but never admit another action
        // from a queue whose owner has not yet handled the stop.
        if !response.user_stopped() {
            self.pipe = Some(pipe);
        }
        Ok(response)
    }

    pub async fn execute(&mut self, request: Request) -> Result<Response> {
        self.check_compatibility()?;
        ensure!(!self.control_only, "desktop service is at capacity");
        ensure!(self.pipe.is_some(), "desktop connection closed");
        ensure!(
            !matches!(request.action, Action::Annotate(_)) || self.supports_annotations,
            "the running desktop service predates annotations. Restart it with the current CyberHand binary."
        );
        let result = self.exchange(Call::Use(Box::new(request))).await;
        if self.pipe.is_none() {
            result.context("desktop response lost; inspect the desktop before retrying")
        } else {
            result
        }
    }

    /// Board-wide user controls have no session selector and never enter
    /// the model's desktop action grammar or its conversation log.
    pub async fn manage_annotations(&mut self, op: annotation::Management) -> Result<Response> {
        self.check_compatibility()?;
        ensure!(
            self.supports_annotations,
            "restart the desktop service to use annotations"
        );
        ensure!(self.can_execute(), "annotation service is unavailable");
        self.exchange(Call::ManageAnnotations(op)).await
    }

    /// Keep a visible pointer and its stop listener between requests. The
    /// physical input lease lasts until the pointer is retired or the pipe
    /// closes. Use [Self::next] to receive stops while waiting for input.
    pub async fn keep_cursor(&mut self) -> Result<()> {
        self.check_compatibility()?;
        ensure!(!self.control_only, "desktop service is at capacity");
        ensure!(
            self.supports_cursor,
            "desktop service does not support a persistent cursor. Run 'cyberhand use daemon stop' then 'cyberhand use daemon start'"
        );
        let reply = self.exchange(Call::KeepCursor).await?;
        ensure!(
            reply.info["keep_cursor"] == true,
            "persistent cursor unavailable"
        );
        Ok(())
    }

    /// Race only a cancellation-safe one-byte read against input. Once
    /// the first byte arrives the terminal frame owns the connection, even
    /// if an input line becomes available before its payload is complete.
    pub async fn next<T>(&mut self, input: impl Future<Output = T>) -> Result<Next<T>> {
        let pipe = self.pipe.as_mut().context("desktop connection closed")?;
        let first = tokio::select! {
            biased;
            result = pipe.read_u8() => result,
            item = input => return Ok(Next::Input(item)),
        };
        let pipe = self.pipe.take().unwrap();
        let prefix = [first.context("desktop service disconnected")?];
        let mut stream = prefix.as_slice().chain(pipe);
        let response = timeout(TRANSFER, receive_reply(&mut stream)).await??;
        ensure!(
            response.user_stopped() || response.info["status"] == "error",
            "unexpected idle response"
        );
        Ok(Next::End(response))
    }

    pub async fn stop(mut self) -> Result<()> {
        let response = self.exchange(Call::Stop).await?;
        ensure!(
            response.info["running"] == false,
            "desktop service did not stop"
        );
        Ok(())
    }
}

// Holding this dedicated pipe is the entire capture lease. Dropping a
// screenshot future closes it, even on cancellation or a process exit.
// Older peers have no overlays and need no extra request.
pub(crate) async fn hide_annotations(home: &Path) -> Result<Option<Client>> {
    let Some(mut client) = Client::connect(home).await? else {
        return Ok(None);
    };
    if !client.supports_annotations {
        return Ok(None);
    }
    ensure!(client.can_execute(), "annotation service is at capacity");
    client
        .exchange(Call::HideAnnotations)
        .await?
        .into_result()?;
    Ok(Some(client))
}

fn status(running: bool) -> Response {
    Response {
        info: json!({"status":"ok", "pid":std::process::id(), "running":running, "stop_protocol":STOP_PROTOCOL, "keep_cursor":true,"annotations":true}),
        jpeg: None,
    }
}

// A final reply must reach its reader before the Windows pipe disappears.
// Wait for the peer to close its end, but never decode another request.
async fn final_reply(pipe: &mut native::Connection, response: &Response) -> Result<()> {
    timeout(TRANSFER, reply(pipe, response)).await??;
    let _ = timeout(CONNECT, pipe.read_u8()).await;
    Ok(())
}

async fn serve_client(
    mut pipe: native::Connection,
    computer: Rc<Computer>,
    control_only: bool,
) -> Result<Option<native::Connection>> {
    let mut call = timeout(CONNECT, receive_call(&mut pipe)).await??;
    ensure!(matches!(call, Call::Status), "expected a desktop handshake");
    if control_only {
        // Enforce the restriction here even for peers that ignore the
        // handshake flag. A stalled management peer cannot hold a slot.
        let mut response = status(true);
        response.info["control_only"] = json!(true);
        timeout(CONNECT, reply(&mut pipe, &response)).await??;
        let next = timeout(CONNECT, receive_call(&mut pipe)).await??;
        return Ok(matches!(next, Call::Stop).then_some(pipe));
    }
    let mut connection = None;
    loop {
        let response = match call {
            Call::Images { .. } => unreachable!("receive_call already assembled image payloads"),
            Call::Status => status(true),
            Call::ManageAnnotations(op) => {
                let info = match op.execute(computer.annotations(), &computer.home).await {
                    Ok(data) => json!({"status":"ok","cursor":false,"data":data}),
                    Err(e) => json!({"status":"error","cursor":false,"error":format!("{e:#}")}),
                };
                Response { info, jpeg: None }
            }
            Call::HideAnnotations => {
                // One capture per connection. Bound the time a stalled
                // peer can keep the user's annotations out of sight.
                let _hidden = computer.annotations().hide_for_capture(None).await?;
                timeout(TRANSFER, reply(&mut pipe, &status(true))).await??;
                let _ = timeout(TRANSFER, pipe.read_u8()).await;
                return Ok(None);
            }
            Call::KeepCursor => {
                connection.get_or_insert_with(Connection::default);
                status(true)
            }
            // The listener acknowledges shutdown only after releasing all
            // active input leases and cancelling the other connections.
            Call::Stop => return Ok(Some(pipe)),
            Call::Use(request) => {
                // Disconnect or pipelining cancels this request. Dropping its
                // future releases outstanding buttons, UI and process locks.
                tokio::select! {
                    biased;
                    _ = pipe.read_u8() => return Ok(None),
                    response = timeout(ACTION, computer.execute_on(*request, connection.as_mut(), None)) => response?,
                }
            }
        };
        if response.user_stopped() {
            final_reply(&mut pipe, &response).await?;
            return Ok(None);
        }
        timeout(TRANSFER, reply(&mut pipe, &response)).await??;
        // A long-lived client must not keep the last screen or tree in RAM.
        drop(response);
        call = if let Some(link) = connection.as_mut() {
            tokio::select! {
                biased;
                result = link.idle() => {
                    let response = link.end(result.unwrap_err());
                    final_reply(&mut pipe, &response).await?;
                    return Ok(None);
                },
                next = receive_call(&mut pipe) => next?,
            }
        } else {
            receive_call(&mut pipe).await?
        };
    }
}

/// Bind before reporting readiness. The OS releases the endpoint on exit.
/// The listener has no periodic work and no virtual desktop of its own.
pub struct Server {
    listener: native::Listener,
    computer: Rc<Computer>,
}

impl Server {
    /// Only the CLI dispatches the private capture entry point. Keep library
    /// servers and in-process controllers independent of the host binary.
    #[cfg(windows)]
    #[doc(hidden)]
    pub fn with_cli_capture(mut self) -> Self {
        // No connections exist until serve consumes the listener.
        Rc::get_mut(&mut self.computer).unwrap().isolate_capture = true;
        self
    }

    pub fn bind(home: &Path) -> Result<Self> {
        let computer = Rc::new(Computer::new(home.to_path_buf())?);
        let listener =
            native::Listener::bind(home, "").context("cannot bind local desktop service")?;
        Ok(Self { listener, computer })
    }

    /// Run on a Tokio runtime thread. Local tasks retain thread-affine desktop
    /// objects and can overlap independent accessibility calls without a pool.
    pub async fn serve(mut self) -> Result<()> {
        LocalSet::new()
            .run_until(async {
                let mut clients = JoinSet::new();
                let mut stop = loop {
                    tokio::select! {
                        biased;
                        done = clients.join_next(), if !clients.is_empty() => {
                            if let Some(Ok(Ok(Some(pipe)))) = done { break pipe; }
                        }
                        pipe = self.listener.accept() => {
                            let pipe = pipe?;
                            if clients.len() < MAX_CLIENTS + CONTROL_SLOTS {
                                let control_only = clients.len() >= MAX_CLIENTS;
                                clients.spawn_local(serve_client(pipe, self.computer.clone(), control_only));
                            }
                        }
                    }
                };
                drop(self.listener);
                clients.shutdown().await;
                drop(self.computer);
                final_reply(&mut stop, &status(false)).await
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Options};

    fn header(magic: &[u8; 4], sizes: &[usize]) -> Vec<u8> {
        let mut bytes = magic.to_vec();
        for &n in sizes {
            bytes.extend_from_slice(&(n as u32).to_le_bytes());
        }
        bytes
    }

    #[tokio::test]
    async fn named_channels_are_disjoint_from_the_daemon_and_other_homes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let mut app = LocalListener::bind(home, "embedded")?;
        assert!(LocalListener::bind(home, "embedded").is_err());
        assert!(LocalListener::bind(home, "").is_err());
        assert!(LocalListener::connect(home, "different").await?.is_none());
        assert!(
            LocalListener::connect(&home.join("other"), "embedded")
                .await?
                .is_none()
        );
        assert!(native::connect(home, "").await?.is_none());
        let mut client = LocalListener::connect(home, "embedded").await?.unwrap();
        let mut server = timeout(CONNECT, app.accept()).await??;
        client.write_u8(42).await?;
        assert_eq!(server.read_u8().await?, 42);
        server.write_u8(27).await?;
        assert_eq!(client.read_u8().await?, 27);
        Ok(())
    }

    #[tokio::test]
    async fn check_sizes_and_version_before_allocating() {
        for packet in [
            header(b"CHU2", &[4]),
            header(&MAGIC, &[0]),
            header(&MAGIC, &[MAX_REQUEST + 1]),
            header(&MAGIC, &[15]),
        ] {
            assert!(receive_call(&mut &packet[..]).await.is_err());
        }
        for packet in [
            header(b"CHU2", &[1, 0]),
            header(&MAGIC, &[0, 0]),
            header(&MAGIC, &[MAX_INFO + 1, 0]),
            header(&MAGIC, &[1, MAX_JPEG + 1]),
        ] {
            assert!(receive_reply(&mut &packet[..]).await.is_err());
        }
    }

    #[tokio::test]
    async fn image_attachments_are_bounded_and_do_not_consume_the_next_request() -> Result<()> {
        use annotation::{Edit, Kind, Picture};
        let mut edit = Edit::new(Kind::Image);
        edit.data = Some(Picture::new(vec![35; MAX_REQUEST + 1])?);
        edit.points.push([10, 20]);
        let request = Request::new(Action::Annotate(vec![edit]), Options::default())?;
        let (call, images) = prepare_call(Call::Use(Box::new(request)))?;
        let mut packet = frame(&call, None)?;
        assert!(packet.len() < 2048);
        assert!(receive_call(&mut packet.as_slice()).await.is_err());
        packet.extend_from_slice(&images[0]);
        packet.extend_from_slice(&frame(&Call::Status, None)?);
        let mut input = packet.as_slice();
        let Call::Use(request) = receive_call(&mut input).await? else {
            unreachable!()
        };
        let Action::Annotate(mut edits) = request.action else {
            unreachable!()
        };
        assert_eq!(edits[0].data.take().unwrap().into_bytes()?, images[0]);
        assert!(matches!(receive_call(&mut input).await?, Call::Status));
        let Call::Images { request, .. } = call else {
            unreachable!()
        };
        let bad = Call::Images {
            request,
            parts: vec![(0, annotation::MAX_BYTES + 1)],
        };
        assert!(
            receive_call(&mut frame(&bad, None)?.as_slice())
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("descriptor")
        );
        Ok(())
    }

    #[tokio::test]
    async fn screenshots_remain_binary_and_frames_do_not_bleed() -> Result<()> {
        let mut wire = Vec::new();
        let jpeg = vec![255, 216, 0, 255, 217];
        let mut image = status(true);
        image.jpeg = Some(jpeg.clone());
        reply(&mut wire, &image).await?;
        assert!(wire.ends_with(&jpeg));
        reply(&mut wire, &status(false)).await?;
        let mut input = &wire[..];
        assert_eq!(receive_reply(&mut input).await?.jpeg, Some(jpeg));
        let next = receive_reply(&mut input).await?;
        assert!(next.jpeg.is_none() && next.info["running"] == false && input.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn fragmented_payloads_and_incomplete_images_are_distinct() -> Result<()> {
        // A tiny duplex capacity forces repeated partial reads of the
        // header, metadata and JPEG, including the last unaligned bytes.
        let (mut writer, mut reader) = tokio::io::duplex(11);
        let mut image = status(true);
        image.jpeg = Some((0..4097).map(|i| i as u8).collect());
        let (_, received) =
            tokio::try_join!(reply(&mut writer, &image), receive_reply(&mut reader))?;
        assert_eq!(received.jpeg, image.jpeg);
        assert_eq!(received.info, image.info);

        let mut truncated = frame(&image.info, Some(4))?;
        truncated.extend_from_slice(&[1, 2, 3]);
        assert!(receive_reply(&mut &truncated[..]).await.is_err());
        let packet = frame(&Call::Status, None)?;
        assert!(matches!(
            receive_call(&mut &packet[..]).await?,
            Call::Status
        ));
        assert!(frame(&image.info, Some(MAX_JPEG + 1)).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn incompatible_service_only_receives_management_requests() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        let mut listener = native::Listener::bind(path, "")?;
        let server = async {
            for advertised in [None, Some(STOP_PROTOCOL + 1)] {
                let mut pipe = listener.accept().await?;
                assert!(matches!(receive_call(&mut pipe).await?, Call::Status));
                let mut response = status(true);
                let fields = response.info.as_object_mut().unwrap();
                fields.remove("stop_protocol");
                if let Some(version) = advertised {
                    fields.insert("stop_protocol".into(), json!(version));
                }
                reply(&mut pipe, &response).await?;
                assert!(matches!(receive_call(&mut pipe).await?, Call::Stop));
                final_reply(&mut pipe, &status(false)).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            for _ in 0..2 {
                let mut client = Client::connect(path).await?.unwrap();
                assert!(!client.can_execute());
                let request = Request::new(Action::Pointer, Options::default())?;
                let error = client.execute(request).await.err().unwrap();
                assert!(error.to_string().contains("daemon stop"));
                client.stop().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn older_daemon_can_run_once_but_cannot_accept_a_cursor_lease() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        let mut listener = native::Listener::bind(path, "")?;
        let server = async {
            let mut pipe = listener.accept().await?;
            assert!(matches!(receive_call(&mut pipe).await?, Call::Status));
            let mut legacy = status(true);
            legacy.info.as_object_mut().unwrap().remove("keep_cursor");
            reply(&mut pipe, &legacy).await?;
            // No unsupported command was sent on this socket.
            assert!(matches!(receive_call(&mut pipe).await?, Call::Use(_)));
            final_reply(&mut pipe, &legacy).await
        };
        let client = async {
            let mut client = Client::connect(path).await?.unwrap();
            let error = client.keep_cursor().await.unwrap_err();
            assert!(error.to_string().contains("daemon stop"));
            assert!(client.can_execute());
            let request = Request::new(Action::Pointer, Options::default())?;
            client.execute(request).await?.into_result()?;
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn idle_client_reads_a_split_stop_frame_and_retires_a_broken_pipe() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        let mut listener = native::Listener::bind(path, "")?;
        let server = async {
            for complete in [true, false] {
                let mut pipe = listener.accept().await?;
                assert!(matches!(receive_call(&mut pipe).await?, Call::Status));
                reply(&mut pipe, &status(true)).await?;
                assert!(matches!(receive_call(&mut pipe).await?, Call::KeepCursor));
                reply(&mut pipe, &status(true)).await?;
                assert!(matches!(receive_call(&mut pipe).await?, Call::Use(_)));
                reply(&mut pipe, &status(true)).await?;
                let packet = frame(&json!({"status":"handoff","reason":"user_stop"}), Some(0))?;
                pipe.write_all(&packet[..1]).await?;
                if complete {
                    tokio::task::yield_now().await;
                    pipe.write_all(&packet[1..]).await?;
                    let _ = pipe.read_u8().await;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            for complete in [true, false] {
                let mut client = Client::connect(path).await?.unwrap();
                client.keep_cursor().await?;
                assert!(matches!(client.next(async { 42 }).await?, Next::Input(42)));
                client
                    .execute(Request::new(Action::Pointer, Options::default())?)
                    .await?;
                let result = client.next(std::future::pending::<()>()).await;
                if complete {
                    assert!(matches!(result?, Next::End(r) if r.user_stopped()));
                } else {
                    assert!(result.is_err());
                }
                assert!(!client.can_execute());
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn user_stop_delivers_one_final_receipt_and_disables_queued_requests() -> Result<()> {
        // Use the real OS transport without acquiring desktop input. An
        // ordinary action error leaves the connection available for a fix.
        let home = tempfile::tempdir()?;
        let path = home.path();
        let mut listener = native::Listener::bind(path, "")?;
        let server = async {
            let mut pipe = listener.accept().await?;
            assert!(matches!(receive_call(&mut pipe).await?, Call::Status));
            reply(&mut pipe, &status(true)).await?;
            assert!(matches!(receive_call(&mut pipe).await?, Call::Use(_)));
            let mut response = Response {
                info: json!({"status":"error","error":"invalid target"}),
                jpeg: None,
            };
            reply(&mut pipe, &response).await?;
            assert!(matches!(receive_call(&mut pipe).await?, Call::Use(_)));
            response.info = json!({"status":"handoff","reason":"user_stop","message":"Stopped."});
            final_reply(&mut pipe, &response).await
        };
        let client = async {
            let mut client = Client::connect(path).await?.unwrap();
            let request = || Request::new(Action::Pointer, Options::default());
            let error = client.execute(request()?).await?;
            assert!(!error.user_stopped() && client.can_execute());
            let last = client.execute(request()?).await?.into_result()?;
            assert!(last.user_stopped() && !client.can_execute());
            assert_eq!(last.info["message"], "Stopped.");
            let err = client.execute(request()?).await.err().unwrap();
            assert_eq!(err.to_string(), "desktop connection closed");
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(server, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn reject_privileged_fields_and_mismatched_actions() -> Result<()> {
        let home = tempfile::tempdir()?;
        let service = Computer::new(home.path().to_owned())?;
        let request = Request::new(Action::Screenshot, Options::default())?;
        let valid = serde_json::to_value(Call::Use(Box::new(request)))?;
        for (path, value) in [
            ("/request/options", json!({"output":"/tmp/new"})),
            (
                "/request/action",
                json!({"kind":"screenshot","output":"new"}),
            ),
            ("/request/action", json!({"kind":"exec","action":"ignored"})),
            (
                "/request/action",
                json!({"kind":"coordinate","action":{"type":"click","at":[1,2],"extra":1}}),
            ),
            ("/request/origin", json!({"caller":"missing directory"})),
            ("/op", json!("run")),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            assert!(serde_json::from_value::<Call>(invalid).is_err(), "{path}");
        }
        for (path, value) in [
            ("/request/options", json!({"input":"accessibility"})),
            ("/request/options", json!({"session":"../other"})),
            ("/request/options", json!({"resume":true,"session":"other"})),
            ("/request/origin/caller", json!("x".repeat(4097))),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            let Call::Use(request) = serde_json::from_value(invalid)? else {
                unreachable!()
            };
            assert!(service.execute(*request).await.into_result().is_err());
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires an idle interactive desktop and the physical input lease"]
    async fn disconnect_cancels_pending_input_and_releases_both_locks() -> Result<()> {
        use crate::{desktop, session};
        use std::fs;
        use tokio::time::sleep;

        let home = tempfile::tempdir()?;
        let path = home.path();
        let server = Server::bind(path)?;
        let clients = async {
            let mut client = Client::connect(path).await?.unwrap();
            let wait = |ms, session| {
                Request::new(
                    Action::Coordinate(desktop::Action::Wait { ms }),
                    Options {
                        no_cursor: true,
                        session,
                        ..Options::default()
                    },
                )
            };
            let mut first = wait(0, None)?;
            // Keep the test independent of a parent agent's task selector.
            first.options.session = None;
            let first = client.execute(first).await?.into_result()?;
            let id = first.info["session"].as_str().unwrap().to_owned();
            let marker = path.join("sessions").join(format!("{id}.cursor"));
            let log = marker.with_extension("jsonl");
            let before = fs::read(&log)?;
            let generation = fs::read(&marker)?;
            // Poll the real client until the new generation proves that the
            // service holds the task and physical leases, then drop the future.
            tokio::select! {
                reply = client.execute(wait(10_000, Some(id.clone()))?) => {
                    anyhow::bail!("wait finished before disconnect: {}", reply?.info)
                }
                _ = async {
                    while fs::read(&marker).unwrap() == generation {
                        sleep(Duration::from_millis(5)).await;
                    }
                } => {}
            }
            assert!(
                !client.can_execute(),
                "cancelled connection must be discarded"
            );
            timeout(Duration::from_secs(2), async {
                while session::coordinate_lock().is_err() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .context("physical lease survived disconnect")?;
            assert_eq!(fs::read(&log)?, before, "cancelled input was recorded");
            let mut next = Client::connect(path).await?.unwrap();
            let reply = next.execute(wait(0, Some(id))?).await?.into_result()?;
            assert_eq!(reply.info["status"], "ok");
            next.stop().await
        };
        timeout(Duration::from_secs(6), async {
            tokio::try_join!(server.serve(), clients)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn full_service_still_accepts_status_and_stop() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        let server = Server::bind(path)?;
        let clients = async {
            let mut idle = Vec::new();
            for _ in 0..MAX_CLIENTS {
                let client = Client::connect(path).await?.unwrap();
                assert!(client.can_execute());
                idle.push(client);
            }
            let mut extra = Client::connect(path).await?.unwrap();
            assert!(!extra.can_execute());
            let request = Request::new(Action::Screenshot, Options::default())?;
            let error = extra.execute(request).await.err().unwrap();
            assert!(error.to_string().contains("capacity"));
            assert!(!path.join("sessions").exists());
            Client::connect(path).await?.unwrap().stop().await?;
            assert!(idle[0].exchange(Call::Status).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(10), async {
            tokio::try_join!(server.serve(), clients)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn endpoint_is_exclusive_and_can_restart_with_idle_clients() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path();
        for _ in 0..2 {
            let service = Server::bind(path)?;
            assert!(Server::bind(path).is_err());
            let client = async {
                let mut idle = Client::connect(path).await?.unwrap();
                assert_eq!(idle.pid(), std::process::id());
                Client::connect(path).await?.unwrap().stop().await?;
                assert!(idle.exchange(Call::Status).await.is_err());
                assert!(idle.pipe.is_none());
                Ok::<_, anyhow::Error>(())
            };
            timeout(Duration::from_secs(5), async {
                tokio::try_join!(service.serve(), client)
            })
            .await??;
            assert!(Client::connect(path).await?.is_none());
        }
        Ok(())
    }
}

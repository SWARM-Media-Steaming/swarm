//! Loopback HTTP proxy: lets a media player that only speaks HTTP read from a
//! peer over QUIC. The Rust counterpart of the Fire TV client's
//! `PeerLoopbackProxy.kt`.
//!
//! A URL is `http://127.0.0.1:{port}/{secret}/{server id}{peer path}`. The
//! listener is on `127.0.0.1` only, but other apps on the device can still
//! reach that, so a request without the random secret is refused before
//! anything about it is looked at. The secret is new for each launch, and again
//! whenever another app was listening where a player may have sent it
//! ([`LoopbackProxy::check`]).
//!
//! One `GET` per socket (`Connection: close`). Bodies are copied chunk by
//! chunk, never held whole, and the peer stream is stopped as soon as the
//! player closes its socket, which is what a seek looks like from here.
//!
//! Which connection a server id means is the caller's business
//! ([`PeerRoutes`]), so a URL keeps working after a reconnect.

use crate::endpoint::send_request;
use rand::RngCore;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarm_core::peer::{ByteRange, PeerRequest, PeerResponseHeader};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{oneshot, watch, Semaphore};
use tokio::task::JoinHandle;

const MAX_HEAD_BYTES: usize = 32 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const COPY_CHUNK_BYTES: usize = 64 * 1024;
/// iOS allows an app 256 open files by default, so another app holding
/// sockets open must not be able to use them all.
const MAX_CONNECTIONS: usize = 128;
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Where a server id leads right now.
pub enum Route {
    Connected(quinn::Connection),
    /// A known server that cannot be reached at the moment.
    Unavailable,
    Unknown,
}

pub trait PeerRoutes: Send + Sync + 'static {
    /// May wait for a reconnect that is already under way.
    fn route(&self, server_id: &str) -> impl Future<Output = Route> + Send;
}

/// What [`LoopbackProxy::check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyCheck {
    Healthy,
    /// The listener had died and is back on the same port: URLs still work.
    Restored,
    /// Another app may have been listening on the port, and so may know the
    /// secret. Both are new: every URL has to be asked for again.
    Moved,
}

/// What a URL starts with. Behind one lock, so that no URL ever sends the new
/// secret to a port that another app has.
struct Address {
    /// Zero while there is none, after a move that failed.
    port: u16,
    secret: String,
}

/// Who answers on the proxy's port.
enum Holder {
    Us,
    Nobody,
    /// Or perhaps nobody: whatever is not certain counts as this.
    SomeoneElse,
}

struct Shared<R> {
    address: Mutex<Address>,
    routes: Arc<R>,
    slots: Arc<Semaphore>,
    /// Our own health checks in flight, by the port they connect from.
    probes: Mutex<Vec<(SocketAddr, oneshot::Sender<()>)>>,
    /// Closed when the proxy is dropped, which ends every response.
    stop: watch::Receiver<()>,
}

pub struct LoopbackProxy<R: PeerRoutes> {
    shared: Arc<Shared<R>>,
    accept: Mutex<Option<JoinHandle<()>>>,
    checking: tokio::sync::Mutex<()>,
    _stop: watch::Sender<()>,
}

impl<R: PeerRoutes> LoopbackProxy<R> {
    /// Must be called from within a Tokio runtime.
    pub fn start(routes: Arc<R>) -> io::Result<Self> {
        let (stop_tx, stop) = watch::channel(());
        let shared = Arc::new(Shared {
            address: Mutex::new(Address::fresh()),
            routes,
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            probes: Mutex::new(Vec::new()),
            stop,
        });
        let proxy = Self {
            shared,
            accept: Mutex::new(None),
            checking: tokio::sync::Mutex::new(()),
            _stop: stop_tx,
        };
        proxy.listen_elsewhere()?;
        Ok(proxy)
    }

    pub fn port(&self) -> u16 {
        self.shared.address.lock().unwrap().port
    }

    /// The URL a player opens for `path` on `server_id`, or `None` when either
    /// would not survive the trip through a URL and a request line.
    pub fn url(&self, server_id: &str, path: &str) -> Option<String> {
        if !is_url_safe_id(server_id) || !is_request_path(path) {
            return None;
        }
        let Address { port, secret } = &*self.shared.address.lock().unwrap();
        Some(format!(
            "http://127.0.0.1:{port}/{secret}/{server_id}{path}"
        ))
    }

    /// Makes sure the listener still accepts connections, and restarts it if
    /// not: iOS closes the sockets of an app it suspends.
    ///
    /// Another app can get the port meanwhile, and then the secret too, from a
    /// player that goes on with its URL. If one holds the port now, the old
    /// secret opens nothing from here on. One that has already let go of it
    /// leaves no trace, so check before a player goes on.
    pub async fn check(&self) -> io::Result<ProxyCheck> {
        let _one_at_a_time = self.checking.lock().await;
        let port = self.port();
        match self.holder(port).await {
            Holder::Us => return Ok(ProxyCheck::Healthy),
            Holder::Nobody => {
                // With our own listener gone for certain, only another app can
                // be in the way.
                let dead = self.accept.lock().unwrap().take();
                if let Some(dead) = dead {
                    dead.abort();
                    let _ = dead.await;
                }
                if let Ok(listener) = listen(port) {
                    self.accept_from(listener);
                    return Ok(ProxyCheck::Restored);
                }
            }
            // The port may still be free for us: on Apple's systems a listener
            // on every address does not prevent that. But that one would get
            // the connections again the next time ours is closed.
            Holder::SomeoneElse => {}
        }
        self.listen_elsewhere()?;
        Ok(ProxyCheck::Moved)
    }

    /// Takes a new port and a new secret.
    fn listen_elsewhere(&self) -> io::Result<()> {
        let listener = {
            let mut address = self.shared.address.lock().unwrap();
            // First, so that the old secret is also gone if the rest fails.
            *address = Address::fresh();
            let listener = listen(0)?;
            address.port = listener.local_addr()?.port();
            listener
        };
        self.accept_from(listener);
        Ok(())
    }

    fn accept_from(&self, listener: TcpListener) {
        let accept = tokio::spawn(accept_loop(listener, Arc::clone(&self.shared)));
        if let Some(previous) = self.accept.lock().unwrap().replace(accept) {
            previous.abort();
        }
    }

    /// Connects to `port` and waits for our accept loop to say it saw that
    /// exact connection. Nothing is sent: if the port now belongs to another
    /// app, it must not be handed the secret.
    async fn holder(&self, port: u16) -> Holder {
        if port == 0 {
            return Holder::SomeoneElse;
        }
        let (seen_tx, seen) = oneshot::channel();
        let connect = async {
            let socket = TcpSocket::new_v4()?;
            socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
            let from = socket.local_addr()?;
            self.shared.probes.lock().unwrap().push((from, seen_tx));
            let _stream = socket
                .connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
                .await?;
            Ok::<_, io::Error>(seen.await.is_ok())
        };
        let connected = tokio::time::timeout(PROBE_TIMEOUT, connect).await;
        // One check runs at a time, so whatever is left is this one's.
        self.shared.probes.lock().unwrap().clear();
        match connected {
            Ok(Ok(true)) => Holder::Us,
            // The one answer that another app's listener cannot give.
            Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => Holder::Nobody,
            _ => Holder::SomeoneElse,
        }
    }
}

impl<R: PeerRoutes> Drop for LoopbackProxy<R> {
    fn drop(&mut self) {
        if let Ok(Some(accept)) = self.accept.get_mut() {
            accept.abort();
        }
    }
}

impl Address {
    /// No port yet, and a secret that nobody has been sent.
    fn fresh() -> Self {
        let mut secret = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut secret);
        Self {
            port: 0,
            secret: hex::encode(secret),
        }
    }
}

/// A server id that can be a URL path segment as it is.
pub fn is_url_safe_id(server_id: &str) -> bool {
    (1..=128).contains(&server_id.len())
        && server_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~:".contains(&b))
        && server_id.bytes().any(|b| b != b'.')
}

fn is_request_path(path: &str) -> bool {
    path.starts_with('/') && path.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
}

fn listen(port: u16) -> io::Result<TcpListener> {
    // The literal IPv4 loopback, as in the URL: "localhost" can be ::1.
    let socket = TcpSocket::new_v4()?;
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    socket.listen(128)
}

async fn accept_loop<R: PeerRoutes>(listener: TcpListener, shared: Arc<Shared<R>>) {
    loop {
        let Ok((stream, from)) = listener.accept().await else {
            // Out of files, or a listener iOS has closed under us: `check`
            // replaces the second kind, so just do not spin until then.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let probe = {
            let mut probes = shared.probes.lock().unwrap();
            let index = probes.iter().position(|(probe, _)| *probe == from);
            index.map(|index| probes.swap_remove(index).1)
        };
        if let Some(seen) = probe {
            let _ = seen.send(());
            continue;
        }
        let Ok(slot) = Arc::clone(&shared.slots).try_acquire_owned() else {
            continue;
        };
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            let _slot = slot;
            let mut stop = shared.stop.clone();
            tokio::select! {
                _ = stop.changed() => {}
                _ = handle(stream, &shared) => {}
            }
        });
    }
}

async fn handle<R: PeerRoutes>(mut stream: TcpStream, shared: &Shared<R>) {
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.split();
    let head = match tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut reader)).await {
        Ok(Ok(head)) => head,
        _ => return,
    };
    let player_left = async {
        let mut ignored = [0u8; 1024];
        while !matches!(reader.read(&mut ignored).await, Ok(0) | Err(_)) {}
    };
    tokio::select! {
        // Dropping the response stops the peer stream, so the server quits
        // sending a range nobody wants any more.
        _ = player_left => {}
        _ = respond(&mut writer, &head, shared) => {}
    }
    let _ = writer.shutdown().await;
}

/// Everything up to the blank line that ends an HTTP request's headers.
async fn read_head(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let search_from = head.len().saturating_sub(3);
        head.extend_from_slice(&chunk[..read]);
        if let Some(end) = head[search_from..]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            head.truncate(search_from + end);
            return String::from_utf8(head).map_err(|_| io::ErrorKind::InvalidData.into());
        }
        if head.len() > MAX_HEAD_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

async fn respond<R: PeerRoutes>(
    writer: &mut (impl AsyncWrite + Unpin),
    head: &str,
    shared: &Shared<R>,
) -> io::Result<()> {
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    let method = request_line.next().unwrap_or_default();
    let target = request_line.next().unwrap_or_default();
    // The secret of this moment, not of when the player connected.
    let admitted = after_secret(target, &shared.address.lock().unwrap().secret);
    let Some(target) = admitted else {
        return write_status(writer, 403).await;
    };
    if method != "GET" {
        return write_status(writer, 405).await;
    }
    let (server_id, path) = split_target(target);
    if !is_request_path(&path) {
        return write_status(writer, 400).await;
    }
    let mut request = PeerRequest {
        path,
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    };
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        if name.eq_ignore_ascii_case("range") {
            request.range = parse_range(value);
        } else if name.eq_ignore_ascii_case("if-none-match") {
            request.if_none_match = parse_entity_tag(value);
        }
    }

    let connection = match shared.routes.route(server_id).await {
        Route::Connected(connection) => connection,
        Route::Unavailable => return write_status(writer, 503).await,
        Route::Unknown => return write_status(writer, 404).await,
    };
    let Ok((header, mut body)) = send_request(&connection, &request).await else {
        return write_status(writer, 503).await;
    };
    if !(200..=599).contains(&header.status) {
        return write_status(writer, 502).await;
    }
    writer.write_all(response_head(&header).as_bytes()).await?;
    if has_no_body(header.status) {
        return Ok(());
    }
    let mut left = header.len;
    while left > 0 {
        let want = left.min(COPY_CHUNK_BYTES as u64) as usize;
        // Ending early leaves the body shorter than its Content-Length, so the
        // player sees a failed read and not a complete file.
        let Ok(Some(chunk)) = body.read_chunk(want, true).await else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        writer.write_all(&chunk.bytes).await?;
        left -= chunk.bytes.len() as u64;
    }
    writer.flush().await?;
    // Take the end of the stream too: dropping it one step earlier would tell
    // the server that its complete response was cancelled.
    let _ = body.read_chunk(1, true).await;
    Ok(())
}

/// The request target after `/{secret}`. Compares the whole secret whatever
/// the first difference, so timing says nothing about it.
fn after_secret<'a>(target: &'a str, secret: &str) -> Option<&'a str> {
    let rest = target.strip_prefix('/')?;
    let (given, rest) = rest.split_at(rest.find('/')?);
    if given.len() != secret.len() {
        return None;
    }
    let difference = given
        .bytes()
        .zip(secret.bytes())
        .fold(0, |acc, (a, b)| acc | (a ^ b));
    (std::hint::black_box(difference) == 0).then_some(rest)
}

/// `/{server id}{path}` in its two parts.
fn split_target(target: &str) -> (&str, String) {
    let target = target.strip_prefix('/').unwrap_or(target);
    let end = target.find(['/', '?']).unwrap_or(target.len());
    let (server_id, path) = target.split_at(end);
    if path.starts_with('/') {
        (server_id, path.to_string())
    } else {
        (server_id, format!("/{path}"))
    }
}

/// `bytes=N-M`, `bytes=N-` or `bytes=-N`. The peer protocol has no multipart
/// ranges, so only the first of a list counts, and anything malformed is
/// ignored, which answers with the whole file.
fn parse_range(value: &str) -> Option<ByteRange> {
    let (unit, ranges) = value.split_once('=')?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = ranges.split(',').next()?.trim().split_once('-')?;
    let number = |digits: &str| {
        digits
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| digits.parse::<u64>().ok())
            .flatten()
    };
    match (start, end) {
        ("", last) => Some(ByteRange::Suffix {
            last: number(last)?,
        }),
        (start, "") => Some(ByteRange::FromTo {
            start: number(start)?,
            end: None,
        }),
        (start, end) => {
            let (start, end) = (number(start)?, number(end)?);
            (start <= end).then_some(ByteRange::FromTo {
                start,
                end: Some(end),
            })
        }
    }
}

/// The first tag of `If-None-Match`, in the bare form the peer protocol uses.
fn parse_entity_tag(value: &str) -> Option<String> {
    let first = value.split(',').next()?.trim();
    let tag = first.strip_prefix("W/").unwrap_or(first).trim_matches('"');
    (!tag.is_empty() && tag != "*").then(|| tag.to_string())
}

fn has_no_body(status: u16) -> bool {
    matches!(status, 204 | 304)
}

fn response_head(header: &PeerResponseHeader) -> String {
    // The peer chooses these. A line break in one would let it write headers
    // of its own, so such a value is dropped.
    let printable = |value: &&String| value.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
    let mut head = format!("HTTP/1.1 {} {}\r\n", header.status, reason(header.status));
    if !has_no_body(header.status) {
        let content_type = header.content_type.as_ref().filter(printable);
        let content_type = content_type.map_or("application/octet-stream", String::as_str);
        head += &format!(
            "Content-Length: {}\r\nContent-Type: {content_type}\r\n",
            header.len
        );
    }
    head += "Accept-Ranges: bytes\r\n";
    if let Some(range) = header.content_range {
        head += &format!(
            "Content-Range: bytes {}-{}/{}\r\n",
            range.start, range.end, range.total
        );
    }
    if let Some(etag) = header
        .etag
        .as_ref()
        .filter(printable)
        .filter(|tag| !tag.contains('"'))
    {
        head += &format!("ETag: \"{etag}\"\r\n");
    }
    head + "Connection: close\r\n\r\n"
}

async fn write_status(writer: &mut (impl AsyncWrite + Unpin), status: u16) -> io::Result<()> {
    let allow = if status == 405 { "Allow: GET\r\n" } else { "" };
    let reason = reason(status);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n{allow}Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    writer.write_all(head.as_bytes()).await?;
    writer.flush().await
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::{connect, listen as listen_quic, read_request, write_response_header};
    use crate::identity::IdentityPem;
    use crate::pin::AllowedPeers;
    use swarm_core::peer::ContentRange;
    use tokio::sync::mpsc;

    /// `home` is connected to [`answer`], `away` cannot be reached.
    struct Peer {
        connection: quinn::Connection,
        _endpoint: quinn::Endpoint,
    }

    impl PeerRoutes for Peer {
        async fn route(&self, server_id: &str) -> Route {
            match server_id {
                "home" => Route::Connected(self.connection.clone()),
                "away" => Route::Unavailable,
                _ => Route::Unknown,
            }
        }
    }

    #[derive(Debug, PartialEq)]
    enum Served {
        Asked(String),
        Delivered,
        Stopped,
    }

    /// A proxy in front of a real QUIC peer, and what that peer saw.
    async fn proxy() -> (LoopbackProxy<Peer>, mpsc::UnboundedReceiver<Served>) {
        let server = IdentityPem::generate().unwrap().load().unwrap();
        let device = IdentityPem::generate().unwrap().load().unwrap();
        let allowed = AllowedPeers::new();
        allowed.replace([device.fingerprint.clone()]);
        let endpoint = listen_quic("127.0.0.1:0".parse().unwrap(), &server, allowed).unwrap();
        let address = endpoint.local_addr().unwrap();
        let (seen_tx, seen) = mpsc::unbounded_channel();
        let accepting = endpoint.clone();
        tokio::spawn(async move {
            let connection = accepting.accept().await.unwrap().await.unwrap();
            while let Ok((send, recv)) = connection.accept_bi().await {
                tokio::spawn(answer(send, recv, seen_tx.clone()));
            }
        });
        let connection = connect(address, &device, &server.fingerprint)
            .await
            .unwrap();
        let peer = Peer {
            connection,
            _endpoint: endpoint,
        };
        (LoopbackProxy::start(Arc::new(peer)).unwrap(), seen)
    }

    /// Answers with the request it received, so that a test sees both sides of
    /// the translation in one response.
    async fn answer(
        mut send: quinn::SendStream,
        mut recv: quinn::RecvStream,
        seen: mpsc::UnboundedSender<Served>,
    ) {
        let request = read_request(&mut recv).await.unwrap();
        let _ = seen.send(Served::Asked(request.path.clone()));
        let body = serde_json::to_vec(&request).unwrap();
        let mut header = PeerResponseHeader {
            status: 200,
            len: body.len() as u64,
            content_type: Some("application/json".into()),
            content_range: None,
            etag: Some("abc".into()),
        };
        match request.path.as_str() {
            "/part" => {
                header.status = 206;
                header.content_range = Some(ContentRange {
                    start: 2,
                    end: 5,
                    total: 9,
                });
            }
            "/unchanged" => header.status = 304,
            "/forged" => header.content_type = Some("video/mp4\r\nX-Forged: 1".into()),
            "/endless" => header.len = u64::MAX,
            _ => {}
        }
        write_response_header(&mut send, &header).await.unwrap();
        if request.path == "/endless" {
            while send.write_all(&[7; 16 * 1024]).await.is_ok() {}
            let _ = seen.send(Served::Stopped);
            return;
        }
        if request.path != "/unchanged" {
            send.write_all(&body).await.unwrap();
        }
        let _ = send.finish();
        let stopped = send.stopped().await;
        let _ = seen.send(if matches!(stopped, Ok(None)) {
            Served::Delivered
        } else {
            Served::Stopped
        });
    }

    /// Sends one raw request and reads until the proxy closes the socket.
    async fn exchange(port: u16, request: String) -> (String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }

    fn target(proxy: &LoopbackProxy<Peer>, server_id: &str, path: &str) -> String {
        let url = proxy.url(server_id, path).unwrap();
        let origin = format!("http://127.0.0.1:{}", proxy.port());
        url.strip_prefix(&origin).unwrap().to_owned()
    }

    #[tokio::test]
    async fn http_requests_become_peer_requests_and_back() {
        let (proxy, mut seen) = proxy().await;
        let whole = "HTTP/1.1 200 OK";
        // Path and extra header; then the status line, a response header, and
        // the peer request (`None`: a response without a body).
        let cases = [
            (
                "/a/b.mp4?x=1",
                "",
                whole,
                "Content-Type: application/json",
                Some(r#"{"path":"/a/b.mp4?x=1"}"#),
            ),
            (
                "/file",
                "Range: bytes=2-5",
                whole,
                "ETag: \"abc\"",
                Some(r#"{"path":"/file","range":{"from_to":{"start":2,"end":5}}}"#),
            ),
            (
                "/file",
                "range: bytes=7-",
                whole,
                "Accept-Ranges: bytes",
                Some(r#"{"path":"/file","range":{"from_to":{"start":7,"end":null}}}"#),
            ),
            (
                "/file",
                "Range: bytes=-3",
                whole,
                "Content-Length: 46",
                Some(r#"{"path":"/file","range":{"suffix":{"last":3}}}"#),
            ),
            (
                "/file",
                "Range: bytes=5-2",
                whole,
                "Content-Length: 16",
                Some(r#"{"path":"/file"}"#),
            ),
            (
                "/file",
                "Range: lines=1-2",
                whole,
                "Content-Length: 16",
                Some(r#"{"path":"/file"}"#),
            ),
            (
                "/file",
                "If-None-Match: W/\"abc\", \"d\"",
                whole,
                "Connection: close",
                Some(r#"{"path":"/file","if_none_match":"abc"}"#),
            ),
            (
                "/part",
                "",
                "HTTP/1.1 206 Partial Content",
                "Content-Range: bytes 2-5/9",
                Some(r#"{"path":"/part"}"#),
            ),
            (
                "/unchanged",
                "",
                "HTTP/1.1 304 Not Modified",
                "ETag: \"abc\"",
                None,
            ),
            (
                "/forged",
                "",
                whole,
                "Content-Type: application/octet-stream",
                Some(r#"{"path":"/forged"}"#),
            ),
        ];
        for (path, extra, status, header, asked) in cases {
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!("{extra}\r\n")
            };
            let request = format!(
                "GET {} HTTP/1.1\r\nHost: x\r\n{extra}\r\n",
                target(&proxy, "home", path)
            );
            let (head, body) = exchange(proxy.port(), request).await;
            let lines: Vec<&str> = head.split("\r\n").collect();
            let case = format!("{path} {extra:?} gave {head:?} {body:?}");
            assert_eq!(lines[0], status, "{case}");
            assert!(lines.contains(&header), "{case}");
            assert_eq!(
                lines.iter().any(|line| line.starts_with("Content-Length")),
                asked.is_some(),
                "{case}"
            );
            assert!(!head.contains("X-Forged"), "{case}");
            assert_eq!(body, asked.unwrap_or_default(), "{case}");
            assert_eq!(
                seen.recv().await,
                Some(Served::Asked(path.into())),
                "{case}"
            );
            assert_eq!(seen.recv().await, Some(Served::Delivered), "{case}");
        }
    }

    #[tokio::test]
    async fn what_is_not_a_players_request_never_reaches_a_peer() {
        let (proxy, mut seen) = proxy().await;
        let right = target(&proxy, "home", "/file");
        let secret = right.split('/').nth(1).unwrap();
        let wrong = right.replace(secret, &"0".repeat(secret.len()));
        let cases = [
            ("no secret", "GET /home/file".to_owned(), "403"),
            ("wrong secret", format!("GET {wrong}"), "403"),
            (
                "part of the secret",
                format!("GET /{}/home/file", &secret[..8]),
                "403",
            ),
            ("wrong secret and method", format!("POST {wrong}"), "403"),
            ("not a read", format!("POST {right}"), "405"),
            (
                "unknown server",
                format!("GET {}", target(&proxy, "elsewhere", "/file")),
                "404",
            ),
            (
                "unreachable server",
                format!("GET {}", target(&proxy, "away", "/file")),
                "503",
            ),
        ];
        for (case, request_line, status) in cases {
            let (head, body) =
                exchange(proxy.port(), format!("{request_line} HTTP/1.1\r\n\r\n")).await;
            assert_eq!(head.split(' ').nth(1), Some(status), "{case}");
            assert_eq!(body, "", "{case}");
        }
        assert!(seen.try_recv().is_err());

        for (server_id, path) in [
            ("a/b", "/x"),
            ("..", "/x"),
            ("", "/x"),
            ("home", "x"),
            ("home", "/x y"),
            ("home", "/x\r\nA: b"),
        ] {
            assert_eq!(proxy.url(server_id, path), None, "{server_id:?} {path:?}");
        }
    }

    #[tokio::test]
    async fn a_player_that_closes_its_socket_stops_the_peer() {
        let (proxy, mut seen) = proxy().await;
        let mut player = TcpStream::connect(("127.0.0.1", proxy.port()))
            .await
            .unwrap();
        let request = format!(
            "GET {} HTTP/1.1\r\n\r\n",
            target(&proxy, "home", "/endless")
        );
        player.write_all(request.as_bytes()).await.unwrap();
        player.read_exact(&mut [0; 200_000]).await.unwrap();
        assert_eq!(seen.recv().await, Some(Served::Asked("/endless".into())));
        assert!(seen.try_recv().is_err());

        drop(player);
        let stopped = tokio::time::timeout(Duration::from_secs(5), seen.recv()).await;
        assert_eq!(stopped.unwrap(), Some(Served::Stopped));
    }

    #[tokio::test]
    async fn a_dead_listener_comes_back_unless_another_app_got_its_port() {
        use ProxyCheck::{Healthy, Moved, Restored};
        // Where another app listens, and whether it did so all along.
        let mut cases = vec![
            ("nobody", None, Restored),
            ("once it is free", Some((Ipv4Addr::LOCALHOST, false)), Moved),
        ];
        // Only Apple's systems allow this next to our own listener.
        if cfg!(target_vendor = "apple") {
            let early = Some((Ipv4Addr::UNSPECIFIED, true));
            cases.push(("on every address, in advance", early, Moved));
        }
        for (case, other_app, expected) in cases {
            let (proxy, _seen) = proxy().await;
            assert_eq!(proxy.check().await.unwrap(), Healthy, "{case}");
            let (port, known) = (proxy.port(), target(&proxy, "home", "/file"));
            let url = proxy.url("home", "/file");

            let listen = |(address, _)| std::net::TcpListener::bind((address, port)).unwrap();
            let early = other_app.filter(|(_, early)| *early).map(listen);
            let is_closed = || {
                let accept = proxy.accept.lock().unwrap();
                let accept = accept.as_ref().unwrap();
                accept.abort();
                accept.is_finished()
            };
            while !is_closed() {
                tokio::task::yield_now().await;
            }
            let _other_app = early.or_else(|| other_app.map(listen));

            assert_eq!(proxy.check().await.unwrap(), expected, "{case}");
            let kept = proxy.url("home", "/file") == url;
            assert_eq!(kept, expected == Restored, "{case}");
            // The other app may have been sent the old URL.
            let known_opens = if kept { "200" } else { "403" };
            let current = target(&proxy, "home", "/file");
            for (target, status) in [(known, known_opens), (current, "200")] {
                let request = format!("GET {target} HTTP/1.1\r\n\r\n");
                let (head, _) = exchange(proxy.port(), request).await;
                assert_eq!(head.split(' ').nth(1), Some(status), "{case}");
            }
            assert_eq!(proxy.check().await.unwrap(), Healthy, "{case}");
        }
    }
}

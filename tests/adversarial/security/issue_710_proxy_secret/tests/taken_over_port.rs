//! Issue #710: "The proxy listens on `127.0.0.1` only and refuses requests
//! without the random per-launch secret."
//!
//! iOS closes the proxy's listener while the app is suspended, and another app
//! can then be the one listening on that port. When SWARM comes back, its player
//! goes on with the URL it has, and so hands the other app the secret. The proxy
//! notices that its port was taken. From then on that secret must open nothing:
//! `127.0.0.1` keeps no app on the device out.
#![cfg(unix)]

use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use swarm_core::peer::PeerResponseHeader;
use swarm_mobile::ffi::*;
use swarm_p2p::endpoint::{listen, read_request, write_response_header};
use swarm_p2p::identity::IdentityPem;
use swarm_p2p::pin::AllowedPeers;

const PLENTY: Duration = Duration::from_secs(20);
const CATALOG: &str = "the titles in this home";

unsafe extern "C" fn record(
    context: *mut c_void,
    _operation: u64,
    json: *const c_char,
    _body: *const u8,
    _body_len: usize,
) {
    let json = unsafe { CStr::from_ptr(json) }.to_str().unwrap();
    // Never freed, so a late callback is safe.
    let ends = unsafe { &*context.cast::<Sender<Value>>() };
    let _ = ends.send(serde_json::from_str(json).unwrap());
}

fn text(value: impl ToString) -> CString {
    CString::new(value.to_string()).unwrap()
}

fn take(returned: *mut c_char) -> Value {
    let value: Value =
        serde_json::from_str(unsafe { CStr::from_ptr(returned) }.to_str().unwrap()).unwrap();
    unsafe { swarm_string_free(returned) };
    value["result"].clone()
}

fn next(ends: &Receiver<Value>) -> Value {
    ends.recv_timeout(PLENTY).expect("no callback")["result"].clone()
}

/// The port and the request target in a proxy URL.
fn proxy_url(client: u64) -> (u16, String) {
    let (server, path) = (text("home"), text("/catalog/manifest"));
    let url = take(unsafe { swarm_proxy_url(client, server.as_ptr(), path.as_ptr()) });
    let url = url["url"].as_str().unwrap();
    let (port, target) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split_once('/'))
        .unwrap();
    (port.parse().unwrap(), format!("/{target}"))
}

fn get(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(PLENTY)).unwrap();
    write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

/// Closes every socket of this process on `address`, as iOS does to a suspended
/// app: the proxy's listener, and what is left of the connections to it. Their
/// descriptors stay taken, by a socket that does nothing.
fn close_listener(address: SocketAddr) {
    let idle = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let is_there = |fd: &i32| {
        if unsafe { libc::fcntl(*fd, libc::F_GETFD) } < 0 {
            return false;
        }
        // Only borrowed: it belongs to the proxy.
        let socket = ManuallyDrop::new(unsafe { TcpListener::from_raw_fd(*fd) });
        socket.local_addr().is_ok_and(|local| local == address)
    };
    let sockets: Vec<i32> = (0..1024).filter(is_there).collect();
    assert!(!sockets.is_empty(), "the proxy does not listen");
    for socket in sockets {
        assert_eq!(unsafe { libc::dup2(idle.as_raw_fd(), socket) }, socket);
    }
}

fn accept(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + PLENTY;
    while Instant::now() < deadline {
        if let Ok((stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            return stream;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the player did not reach the other app");
}

/// A media server that `phone` may connect to. Every answer is [`CATALOG`].
async fn media_server(phone: &Value) -> (SocketAddr, String) {
    let identity = IdentityPem::generate().unwrap().load().unwrap();
    let allowed = AllowedPeers::new();
    allowed.replace([phone["fingerprint"].as_str().unwrap().to_owned()]);
    let endpoint = listen("127.0.0.1:0".parse().unwrap(), &identity, allowed).unwrap();
    let address = endpoint.local_addr().unwrap();
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let connection = incoming.await.unwrap();
            tokio::spawn(async move {
                while let Ok((mut send, mut receive)) = connection.accept_bi().await {
                    let _ = read_request(&mut receive).await;
                    let header = PeerResponseHeader {
                        status: 200,
                        len: CATALOG.len() as u64,
                        content_type: None,
                        content_range: None,
                        etag: None,
                    };
                    let _ = write_response_header(&mut send, &header).await;
                    let _ = send.write_all(CATALOG.as_bytes()).await;
                    let _ = send.finish();
                }
            });
        }
    });
    (address, identity.fingerprint)
}

#[test]
fn a_secret_that_another_app_was_sent_opens_nothing() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // Which address the other app listens on, and whether it was there already.
    // Apple's systems allow a listener on every address next to one on
    // 127.0.0.1, which gets the connections until that one is closed.
    let mut cases = vec![("127.0.0.1, once it is free", Ipv4Addr::LOCALHOST, false)];
    if cfg!(target_vendor = "apple") {
        cases.push(("every address, in advance", Ipv4Addr::UNSPECIFIED, true));
    }
    let mut let_in = Vec::new();
    for (case, address, in_advance) in cases {
        let phone = take(swarm_identity_create());
        let (server, fingerprint) = runtime.block_on(media_server(&phone));
        let started = take(unsafe { swarm_start(text(&phone).as_ptr()) });
        let client = started["client"].as_u64().unwrap();
        let (sender, ends) = channel::<Value>();
        let context = Box::into_raw(Box::new(sender)).cast();
        let target = text(json!({
            "server_id": "home",
            "fingerprint": fingerprint,
            "lan_address": server,
            "allow_punch": false,
        }));
        unsafe { swarm_connect(client, target.as_ptr(), Some(record), context) };
        assert_eq!(next(&ends)["route"], "lan", "{case}");
        let (port, player_target) = proxy_url(client);
        assert!(get(port, &player_target).ends_with(CATALOG), "{case}");

        // SWARM is suspended, and the other app gets its port.
        let bind = || TcpListener::bind((address, port)).unwrap();
        let early = in_advance.then(bind);
        close_listener(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let other_app = early.unwrap_or_else(bind);

        // SWARM is back, and so is its player, before anyone has checked.
        let mut player = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(player, "GET {player_target} HTTP/1.1\r\n\r\n").unwrap();
        drop(player);
        let mut overheard = String::new();
        accept(&other_app).read_to_string(&mut overheard).unwrap();
        let stolen_target = overheard.split(' ').nth(1).unwrap();

        swarm_network_changed(client, Some(record), context);
        let report = next(&ends);
        assert_ne!(report["proxy"], "failed", "{case}");
        let before = (port, player_target);
        let (port, player_target) = proxy_url(client);
        assert!(get(port, &player_target).ends_with(CATALOG), "{case}");
        // The app only asks for its URLs again when it is told to.
        let same_url = before == (port, player_target);
        assert!(same_url || report["proxy"] == "moved", "{case}: {report}");

        // The other app can find the port by trying them all.
        let response = get(port, stolen_target);
        if !response.starts_with("HTTP/1.1 403 ") {
            let_in.push(format!(
                "listening on {case}: proxy {}, the other app got {response:?}",
                report["proxy"]
            ));
        }
        swarm_stop(client);
    }
    assert!(let_in.is_empty(), "{let_in:#?}");
}

//! Issue #710: "The proxy listens on `127.0.0.1` only and refuses requests
//! without the random per-launch secret."
//!
//! As in `taken_over_port.rs`, another app gets the proxy's port while SWARM is
//! suspended, and is sent the secret by a player that goes on. This one then
//! stops listening, before SWARM checks its proxy. The check finds the port free
//! and knows only that its own listener had died. The secret the other app has
//! must open nothing all the same.
#![cfg(unix)]

use serde_json::Value;
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
use swarm_mobile::ffi::*;

const PLENTY: Duration = Duration::from_secs(20);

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

fn take(returned: *mut c_char) -> Value {
    let value: Value =
        serde_json::from_str(unsafe { CStr::from_ptr(returned) }.to_str().unwrap()).unwrap();
    unsafe { swarm_string_free(returned) };
    value["result"].clone()
}

/// The port and the request target in a proxy URL.
fn proxy_url(client: u64) -> (u16, String) {
    let url = unsafe { swarm_proxy_url(client, c"home".as_ptr(), c"/catalog/manifest".as_ptr()) };
    let url = take(url)["url"].as_str().unwrap().to_owned();
    let (port, target) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split_once('/'))
        .unwrap();
    (port.parse().unwrap(), format!("/{target}"))
}

/// Whether the proxy lets this request in. No server is connected, so one with
/// the right secret gets as far as a `404`.
fn is_let_in(port: u16, target: &str) -> bool {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(PLENTY)).unwrap();
    write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    match response.split(' ').nth(1) {
        Some("403") => false,
        Some("404") => true,
        _ => panic!("unexpected answer: {response:?}"),
    }
}

/// Closes every socket of this process on `address`, as iOS does to a suspended
/// app. Their descriptors stay taken, by a socket that does nothing.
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

#[test]
fn a_secret_that_another_app_was_sent_opens_nothing_once_it_lets_go_of_the_port() {
    let identity = CString::new(take(swarm_identity_create()).to_string()).unwrap();
    let client = take(unsafe { swarm_start(identity.as_ptr()) });
    let client = client["client"].as_u64().unwrap();
    let (port, player_target) = proxy_url(client);
    assert!(is_let_in(port, &player_target));

    // SWARM is suspended, and the other app gets its port.
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    close_listener(address);
    let other_app = TcpListener::bind(address).unwrap();

    // SWARM is back, and so is its player, before anyone has checked. The
    // connection is made before `accept`, so that cannot wait forever.
    let mut player = TcpStream::connect(address).unwrap();
    write!(player, "GET {player_target} HTTP/1.1\r\n\r\n").unwrap();
    drop(player);
    let mut overheard = String::new();
    let (mut from_player, _) = other_app.accept().unwrap();
    from_player.read_to_string(&mut overheard).unwrap();
    let stolen_target = overheard.split(' ').nth(1).unwrap();
    drop((from_player, other_app));

    let (sender, ends) = channel::<Value>();
    let context = Box::into_raw(Box::new(sender)).cast();
    swarm_network_changed(client, Some(record), context);
    let report = ends.recv_timeout(PLENTY).expect("no callback")["result"].clone();

    let before = (port, player_target);
    let (port, player_target) = proxy_url(client);
    assert!(is_let_in(port, &player_target), "{report}");
    // The app only asks for its URLs again when it is told to.
    let same_url = before == (port, player_target);
    assert!(same_url || report["proxy"] == "moved", "{report}");

    // The other app can find the port by trying them all.
    assert!(
        !is_let_in(port, stolen_target),
        "the other app gets in with the secret it was sent: {report}"
    );
    swarm_stop(client);
}

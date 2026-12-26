//! The C interface, called the way Swift calls it: raw pointers, a callback
//! on a thread of the library's own, and mistakes.

mod support;

use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;
use support::Home;
use swarm_mobile::client::Identity;
use swarm_mobile::ffi::*;

const PLENTY: Duration = Duration::from_secs(20);

struct Call {
    operation: u64,
    json: Value,
    body: Vec<u8>,
}

/// Collects callbacks. Its context is freed only when the test is over.
struct Inbox {
    calls: Receiver<Call>,
    context: *mut Sender<Call>,
}

impl Inbox {
    fn new() -> Self {
        let (sender, calls) = channel();
        Self {
            calls,
            context: Box::into_raw(Box::new(sender)),
        }
    }

    fn context(&self) -> *mut c_void {
        self.context.cast()
    }

    fn next(&self) -> Call {
        self.calls.recv_timeout(PLENTY).expect("no callback")
    }

    /// The end of `operation`, which must be the next callback.
    fn end_of(&self, operation: u64) -> Value {
        let call = self.next();
        assert_eq!(call.operation, operation, "{}", call.json);
        call.json
    }

    /// The next `count` operations to end, in the order they were started, and
    /// the error code of each.
    fn endings(&self, count: usize) -> Vec<(u64, String)> {
        let calls = std::iter::repeat_with(|| self.next());
        let ends = calls.filter(|call| call.json.get("event").is_none());
        let mut ends: Vec<_> = ends
            .take(count)
            .map(|call| (call.operation, code(&call.json).to_owned()))
            .collect();
        ends.sort_unstable();
        ends
    }

    fn assert_quiet(&self) {
        let more = self
            .calls
            .recv_timeout(Duration::from_millis(300))
            .map(|call| call.json);
        assert_eq!(more, Err(RecvTimeoutError::Timeout));
    }
}

unsafe extern "C" fn record(
    context: *mut c_void,
    operation: u64,
    json: *const c_char,
    body: *const u8,
    body_len: usize,
) {
    let json = unsafe { CStr::from_ptr(json) }.to_str().unwrap();
    let json: Value = serde_json::from_str(json).unwrap();
    let body = if body.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(body, body_len) }.to_vec()
    };
    let calls = unsafe { &*context.cast::<Sender<Call>>() };
    let _ = calls.send(Call {
        operation,
        json,
        body,
    });
}

fn text(value: impl ToString) -> CString {
    CString::new(value.to_string()).unwrap()
}

/// Reads and frees a string the library returned.
fn take(returned: *mut c_char) -> Value {
    let value = unsafe { CStr::from_ptr(returned) }
        .to_str()
        .unwrap()
        .to_owned();
    unsafe { swarm_string_free(returned) };
    serde_json::from_str(&value).unwrap()
}

fn start() -> (u64, Identity) {
    let identity = take(swarm_identity_create())["result"].clone();
    let started = take(unsafe { swarm_start(text(&identity).as_ptr()) });
    let client = started["result"]["client"].as_u64().expect("started");
    (client, serde_json::from_value(identity).unwrap())
}

fn code(outcome: &Value) -> &str {
    outcome["error"]["code"].as_str().unwrap_or("none")
}

fn cancelled(operations: &[u64]) -> Vec<(u64, String)> {
    let ends = operations.iter().map(|o| (*o, "cancelled".to_owned()));
    ends.collect()
}

/// Somewhere that takes packets, or a TCP connection, and never answers.
fn silence() -> (std::net::UdpSocket, std::net::TcpListener) {
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    (udp, std::net::TcpListener::bind("127.0.0.1:0").unwrap())
}

#[test]
fn an_app_connects_reads_and_leaves() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let home = runtime.block_on(Home::start(100_000));
    let (client, identity) = start();
    home.allow(&identity);
    let inbox = Inbox::new();
    let target = text(json!({
        "server_id": "home",
        "fingerprint": home.identity.fingerprint,
        "lan_address": home.address,
        "allow_punch": false,
    }));
    let connect = unsafe { swarm_connect(client, target.as_ptr(), Some(record), inbox.context()) };
    let connected = json!({"result": {"server_id": "home", "route": "lan"}});
    assert_eq!(inbox.end_of(connect), connected);

    let server = text("home");
    let film = text(json!({"path": home.film_path}));
    unsafe {
        swarm_request(
            client,
            server.as_ptr(),
            film.as_ptr(),
            Some(record),
            inbox.context(),
        )
    };
    let response = inbox.next();
    assert_eq!(response.json["result"]["status"], 200);
    assert!(response.body == home.film);

    let path = text(&home.film_path);
    let url = take(unsafe { swarm_proxy_url(client, server.as_ptr(), path.as_ptr()) });
    let url = url["result"]["url"].as_str().unwrap().to_owned();
    let read = runtime.block_on(async { reqwest::get(&url).await.unwrap().bytes().await.unwrap() });
    assert!(read == home.film);

    let check = swarm_network_changed(client, Some(record), inbox.context());
    let healthy =
        json!({"result": {"proxy": "ok", "servers": [{"server_id": "home", "route": "lan"}]}});
    assert_eq!(inbox.end_of(check), healthy);

    unsafe { swarm_disconnect(client, server.as_ptr()) };
    let request = unsafe {
        swarm_request(
            client,
            server.as_ptr(),
            film.as_ptr(),
            Some(record),
            inbox.context(),
        )
    };
    assert_eq!(code(&inbox.end_of(request)), "server_offline");
    swarm_stop(client);
    let gone = runtime.block_on(async {
        tokio::time::timeout(PLENTY, async { while reqwest::get(&url).await.is_ok() {} }).await
    });
    gone.expect("the proxy outlives its client");
    inbox.assert_quiet();
}

#[test]
fn bad_input_is_an_error_and_never_a_crash() {
    let (client, _) = start();
    let inbox = Inbox::new();
    let not_utf8 = CString::new([0xff, 0xfe]).unwrap();
    let secret = "do-not-repeat-this-token";
    let bad = [
        ("NULL", null()),
        ("not UTF-8", not_utf8.as_ptr()),
        ("empty", c"".as_ptr()),
        ("not JSON", c"do-not-repeat-this-token".as_ptr()),
        ("wrong type", c"[1]".as_ptr()),
        (
            "wrong field",
            c"{\"path\":1,\"token\":\"do-not-repeat-this-token\"}".as_ptr(),
        ),
    ];
    let server = text("home");
    for (case, input) in bad {
        let started = take(unsafe { swarm_start(input) });
        assert_eq!(code(&started), "internal", "swarm_start: {case}");
        let context = inbox.context();
        let operations = unsafe {
            [
                (
                    "swarm_open_signaling",
                    swarm_open_signaling(client, input, Some(record), context),
                ),
                (
                    "swarm_connect",
                    swarm_connect(client, input, Some(record), context),
                ),
                (
                    "swarm_request",
                    swarm_request(client, server.as_ptr(), input, Some(record), context),
                ),
                (
                    "swarm_check_network",
                    swarm_check_network(client, input, Some(record), context),
                ),
            ]
        };
        for (function, operation) in operations {
            let outcome = inbox.end_of(operation);
            assert_eq!(code(&outcome), "internal", "{function}: {case}");
            assert!(
                !outcome.to_string().contains(secret),
                "{function} repeats its input"
            );
        }
        unsafe { swarm_disconnect(client, input) };
    }

    let path = text("/x");
    let urls = unsafe {
        [
            swarm_proxy_url(client, null(), path.as_ptr()),
            swarm_proxy_url(client, server.as_ptr(), null()),
            swarm_proxy_url(client, text("../x").as_ptr(), path.as_ptr()),
            swarm_proxy_url(client + 1000, server.as_ptr(), path.as_ptr()),
        ]
    };
    for url in urls {
        assert_eq!(code(&take(url)), "internal");
    }

    // Without a callback there is nobody to tell, so nothing starts.
    assert_eq!(swarm_network_changed(client, None, null_mut()), 0);
    unsafe { swarm_string_free(null_mut()) };
    swarm_cancel(client, 12345);
    swarm_stop(client);
    swarm_stop(client);
    swarm_cancel(client, 12345);
    let after = swarm_network_changed(client, Some(record), inbox.context());
    assert_eq!(code(&inbox.end_of(after)), "internal");
    inbox.assert_quiet();
}

#[test]
fn every_operation_ends_once_however_it_is_stopped() {
    let (udp, tcp) = silence();
    let target = text(json!({
        "server_id": "home",
        "fingerprint": "0".repeat(64),
        "lan_address": udp.local_addr().unwrap(),
        "allow_punch": false,
    }));
    let away = text(json!({
        "server_id": "away",
        "fingerprint": "0".repeat(64),
        "allow_punch": true,
    }));
    let session = text(json!({
        "service_url": format!("http://{}", tcp.local_addr().unwrap()),
        "token": "token",
        "device_id": "device",
    }));
    let inbox = Inbox::new();
    let open = |client| unsafe {
        swarm_open_signaling(client, session.as_ptr(), Some(record), inbox.context())
    };
    let connect = |client, target: &CString| unsafe {
        swarm_connect(client, target.as_ptr(), Some(record), inbox.context())
    };

    let (client, _) = start();
    let operations = [open(client), connect(client, &target)];
    let running = json!({"event": {"type": "signaling", "state": "connecting"}});
    assert_eq!(inbox.next().json, running);
    for operation in [operations, operations].concat() {
        swarm_cancel(client, operation);
    }
    assert_eq!(inbox.endings(2), cancelled(&operations));

    // Disconnecting is another way to give up on a connection attempt.
    let (signaling, attempt) = (open(client), connect(client, &target));
    unsafe { swarm_disconnect(client, c"home".as_ptr()) };
    assert_eq!(inbox.endings(1), cancelled(&[attempt]));
    swarm_stop(client);
    assert_eq!(inbox.endings(1), cancelled(&[signaling]));

    // An attempt that waits for signaling must not take the end of it for a
    // fault. With this many operations, one that hears of the stop late has
    // time to notice.
    for round in 0..20 {
        let (client, _) = start();
        let replaced = open(client);
        let wait = || connect(client, &away);
        let mut operations: Vec<u64> = std::iter::repeat_with(wait).take(500).collect();
        operations.extend([open(client), wait()]);
        assert_eq!(inbox.endings(1), cancelled(&[replaced]), "round {round}");
        swarm_stop(client);
        let endings = inbox.endings(operations.len());
        let (ended, mut codes): (Vec<_>, Vec<_>) = endings.into_iter().unzip();
        codes.dedup();
        assert_eq!(codes, ["cancelled"], "round {round}");
        assert_eq!(ended, operations, "round {round}");
    }
    inbox.assert_quiet();
}

#[test]
fn calls_take_effect_in_the_order_they_were_made() {
    let (_udp, tcp) = silence();
    let session = text(json!({
        "service_url": format!("http://{}", tcp.local_addr().unwrap()),
        "token": "token",
        "device_id": "device",
    }));
    let target = text(json!({
        "server_id": "home",
        "fingerprint": "0".repeat(64),
        "allow_punch": true,
    }));
    let inbox = Inbox::new();
    // Whether background work overtakes a call is up to the scheduler, so this
    // takes a few rounds to notice.
    for round in 0..100 {
        let (client, _) = start();
        let open = || unsafe {
            swarm_open_signaling(client, session.as_ptr(), Some(record), inbox.context())
        };
        let sessions: Vec<u64> = std::iter::repeat_with(open).take(10).collect();
        let connect =
            unsafe { swarm_connect(client, target.as_ptr(), Some(record), inbox.context()) };
        let last = open();
        // The last session stays, and the connection attempt waits for it, also
        // when it was waiting for an earlier one.
        assert_eq!(inbox.endings(10), cancelled(&sessions), "round {round}");
        swarm_stop(client);
        let endings = inbox.endings(2);
        assert_eq!(endings, cancelled(&[connect, last]), "round {round}");
    }
    inbox.assert_quiet();
}

#[test]
fn a_client_can_be_stopped_from_inside_its_own_callback() {
    unsafe extern "C" fn stop(
        context: *mut c_void,
        operation: u64,
        json: *const c_char,
        body: *const u8,
        body_len: usize,
    ) {
        let (client, inbox) = unsafe { &*context.cast::<(u64, *mut c_void)>() };
        swarm_cancel(*client, operation);
        swarm_stop(*client);
        unsafe { record(*inbox, operation, json, body, body_len) };
    }
    let inbox = Inbox::new();
    let (client, _) = start();
    let context = Box::into_raw(Box::new((client, inbox.context())));
    let check = swarm_network_changed(client, Some(stop), context.cast());
    assert_eq!(
        inbox.end_of(check),
        json!({"result": {"proxy": "ok", "servers": []}})
    );
    let after = swarm_network_changed(client, Some(record), inbox.context());
    assert_eq!(code(&inbox.end_of(after)), "internal");
    drop(unsafe { Box::from_raw(context) });
}

#[test]
fn pairing_rejects_non_lan_and_non_pairing_requests() {
    let (client, _) = start();
    let inbox = Inbox::new();
    for (address, request) in [
        ("203.0.113.10:8543", json!({"action":"info"})),
        (
            "127.0.0.1:8543",
            json!({"action":"begin","fingerprint":"x","name":"test"}),
        ),
        ("192.168.1.2:8543", json!({"action":"begin_testing"})),
    ] {
        let op = unsafe {
            swarm_pair(
                client,
                text(address).as_ptr(),
                text(request).as_ptr(),
                Some(record),
                inbox.context(),
            )
        };
        assert_eq!(code(&inbox.end_of(op)), "internal");
    }
    swarm_stop(client);
}

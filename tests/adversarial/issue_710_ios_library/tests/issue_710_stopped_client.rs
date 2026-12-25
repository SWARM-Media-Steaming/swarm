//! Issue #710: "Each error code is produced by its own situation", and
//! "`cancelled`, `internal` | Cancelled by the app, or anything else" next to
//! "`service_unreachable` | The SWARM service cannot be reached".
//!
//! The app stops its client while signaling is still connecting and a connection
//! attempt waits for it. The app cancelled that attempt. Nothing says that the
//! service cannot be reached.

mod support;

use serde_json::json;
use std::ffi::{c_char, c_void, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use support::*;
use swarm_mobile::ffi::{swarm_cancel, swarm_connect, swarm_stop};

const ROUNDS: usize = 30;
/// Operations started earlier. When the first of them ends, the last one
/// started takes its place in the order in which a stop reaches them. So with
/// these the attempt that waits for signaling is reached well after signaling
/// itself. With few of them the same goes wrong, but only now and then.
const EARLIER: usize = 1000;

/// The operation whose end to wait for. Zero once it has ended.
static AWAITED: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn note_end(
    _context: *mut c_void,
    operation: u64,
    _json: *const c_char,
    _body: *const u8,
    _body_len: usize,
) {
    let _ = AWAITED.compare_exchange(operation, 0, Ordering::SeqCst, Ordering::SeqCst);
}

#[test]
fn stopping_a_client_cancels_an_attempt_that_waits_for_signaling() {
    // Neither ever answers.
    let server = std::net::UdpSocket::bind(loopback()).unwrap();
    let service = std::net::TcpListener::bind(loopback()).unwrap();
    let url = format!("http://{}", service.local_addr().unwrap());
    let fingerprint = "0".repeat(64);
    let phone = create_identity();

    let elsewhere = json!({
        "server_id": "elsewhere",
        "fingerprint": fingerprint,
        "lan_address": server.local_addr().unwrap(),
        "allow_punch": false,
    });
    let elsewhere = CString::new(elsewhere.to_string()).unwrap();

    let mut wrong = Vec::new();
    for _ in 0..ROUNDS {
        let app = App::start(&phone);
        let earlier = [(); EARLIER].map(|()| unsafe {
            swarm_connect(app.client, elsewhere.as_ptr(), Some(note_end), null_mut())
        });
        let signaling = app.open_signaling(&url, "token");
        let connect = app.connect("home", &fingerprint);

        AWAITED.store(earlier[0], Ordering::SeqCst);
        swarm_cancel(app.client, earlier[0]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while AWAITED.load(Ordering::SeqCst) != 0 {
            assert!(Instant::now() < deadline, "a cancelled operation goes on");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(2));

        swarm_stop(app.client);
        for _ in 0..2 {
            let (operation, end) = app.wait_for(|_, json| json.get("event").is_none());
            assert!([signaling, connect].contains(&operation));
            if end["error"]["code"] != "cancelled" {
                wrong.push(end);
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {ROUNDS} stopped clients reported something else: {}",
        wrong.len(),
        wrong[0]
    );
}

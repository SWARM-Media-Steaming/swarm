//! The C interface. `scripts/build_ios_framework.sh` generates the header from
//! this file, so the comments here are its documentation.
//!
//! Three things keep a mistake in an app from becoming memory corruption or a
//! crash here: a client is a number looked up in a table and never a pointer,
//! every pointer that comes in is checked and copied before the call returns,
//! and no panic leaves a function in this file.

use crate::client::{Client, Identity, NetworkReport, Target};
use crate::error::Failure;
use crate::network::{NetworkCheck, NetworkStatus};
use crate::signaling::SessionConfig;
use futures_util::FutureExt;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use swarm_core::peer::PeerRequest;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

/// Receives what an operation produces. `json` holds exactly one of:
///
/// - `{"result": ...}`: finished.
/// - `{"error": {"code": "...", "message": "..."}}`: finished without a
///   result. The codes are listed in the README. The message is for
///   developers and never holds a token, key, secret or address.
/// - `{"event": ...}`: news from an operation that is still running. Only
///   swarm_open_signaling sends these.
///
/// Every operation ends with exactly one `result` or `error`, also when it is
/// cancelled or its client is stopped, so that is when to release `context`.
/// Without a callback an operation does not start, and its number is 0.
///
/// Calls arrive one at a time on a background thread owned by this library.
/// Return quickly. Any function here may be called from inside one. `json` and
/// `body` are only valid during the call. `body` is only used by
/// swarm_request, and is NULL when there is none.
pub type SwarmCallback = Option<
    unsafe extern "C" fn(
        context: *mut c_void,
        operation: u64,
        json: *const c_char,
        body: *const u8,
        body_len: usize,
    ),
>;

struct Session {
    client: Client,
    /// Cancels one operation.
    operations: Mutex<HashMap<u64, CancellationToken>>,
    /// Cancels all of them. Not the parent of the tokens above: a parent
    /// cancels its children one by one, and an operation that comes late would
    /// see others end, such as signaling, before it hears why.
    stop: CancellationToken,
}

/// Shared by every client and never shut down: a client can be stopped from
/// inside a callback, where waiting for a runtime to end is not possible.
static RUNTIME: LazyLock<Option<Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("swarm-mobile")
        .enable_all()
        .build()
        .ok()
});
static SESSIONS: LazyLock<Mutex<HashMap<u64, Arc<Session>>>> = LazyLock::new(Mutex::default);
/// Numbers clients and operations. Never zero, never used twice.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static DELIVERIES: LazyLock<mpsc::Sender<Delivery>> = LazyLock::new(|| {
    let (sender, deliveries) = mpsc::channel::<Delivery>();
    let _ = std::thread::Builder::new()
        .name("swarm-callbacks".into())
        .spawn(move || deliveries.into_iter().for_each(Delivery::make));
    sender
});

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> Result<&'static Runtime, Failure> {
    RUNTIME
        .as_ref()
        .ok_or(Failure::invalid("could not start background work"))
}

fn session(client: u64) -> Result<Arc<Session>, Failure> {
    let session = lock(&SESSIONS).get(&client).cloned();
    session.ok_or(Failure::invalid("this client is not running"))
}

// ------------------------------------------------------------ in and out ----

/// # Safety
/// `text` is NULL or points to a NUL-terminated string.
unsafe fn read_text(text: *const c_char) -> Result<String, Failure> {
    if text.is_null() {
        return Err(Failure::invalid("a required argument is NULL"));
    }
    let text = unsafe { CStr::from_ptr(text) }.to_str();
    text.map(str::to_owned)
        .map_err(|_| Failure::invalid("an argument is not UTF-8"))
}

/// # Safety
/// As for [`read_text`].
unsafe fn read_json<T: DeserializeOwned>(text: *const c_char) -> Result<T, Failure> {
    let text = unsafe { read_text(text) }?;
    // The parser's own message can quote the input, which may hold a token.
    serde_json::from_str(&text)
        .map_err(|_| Failure::invalid("an argument is not the expected JSON"))
}

fn envelope(outcome: Result<serde_json::Value, Failure>) -> String {
    match outcome {
        Ok(result) => json!({ "result": result }),
        Err(error) => json!({ "error": error }),
    }
    .to_string()
}

fn to_value(value: impl Serialize) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// Runs a call that answers at once, and hands its answer to the app.
fn answer(call: impl FnOnce() -> Result<serde_json::Value, Failure>) -> *mut c_char {
    let outcome = catch_unwind(AssertUnwindSafe(call)).unwrap_or(Err(Failure::PANICKED));
    // JSON escapes NUL, so this cannot fail.
    CString::new(envelope(outcome)).map_or(std::ptr::null_mut(), CString::into_raw)
}

// ------------------------------------------------------------- callbacks ----

struct Receiver {
    callback: unsafe extern "C" fn(*mut c_void, u64, *const c_char, *const u8, usize),
    context: *mut c_void,
    operation: u64,
}

// SAFETY: the context is never looked at here, only passed back. The header
// says that happens on another thread.
unsafe impl Send for Receiver {}
unsafe impl Sync for Receiver {}

impl Receiver {
    fn send(self: &Arc<Self>, json: String, body: Vec<u8>) {
        let receiver = Arc::clone(self);
        let _ = DELIVERIES.send(Delivery {
            receiver,
            json,
            body,
        });
    }
}

struct Delivery {
    receiver: Arc<Receiver>,
    json: String,
    body: Vec<u8>,
}

impl Delivery {
    fn make(self) {
        let Ok(json) = CString::new(self.json) else {
            return;
        };
        let body = if self.body.is_empty() {
            std::ptr::null()
        } else {
            self.body.as_ptr()
        };
        let Receiver {
            callback,
            context,
            operation,
        } = *self.receiver;
        // SAFETY: the app promised a callable function. Both buffers outlive
        // the call.
        unsafe { callback(context, operation, json.as_ptr(), body, self.body.len()) };
    }
}

/// The one place an operation reports to. Whatever happens to the operation,
/// dropping this makes sure that the app hears the end of it exactly once.
struct Reply {
    receiver: Arc<Receiver>,
    finished: bool,
}

impl Reply {
    fn finish(mut self, outcome: Result<Finished, Failure>) {
        self.finished = true;
        let (value, body) = match outcome {
            Ok(Finished { value, body }) => (Ok(value), body),
            Err(failure) => (Err(failure), Vec::new()),
        };
        self.receiver.send(envelope(value), body);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if !self.finished {
            self.receiver
                .send(envelope(Err(Failure::PANICKED)), Vec::new());
        }
    }
}

struct Finished {
    value: serde_json::Value,
    body: Vec<u8>,
}

impl Finished {
    fn with(value: impl Serialize) -> Self {
        Self {
            value: to_value(value),
            body: Vec::new(),
        }
    }
}

/// Starts an operation in the background and returns its number. `prepare`
/// runs before this returns, while the app's pointers are still valid.
fn launch<F>(
    client: u64,
    callback: SwarmCallback,
    context: *mut c_void,
    prepare: impl FnOnce(Arc<Session>, Arc<Receiver>) -> Result<F, Failure>,
) -> u64
where
    F: Future<Output = Result<Finished, Failure>> + Send + 'static,
{
    let Some(callback) = callback else {
        return 0;
    };
    let operation = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let reply = Reply {
            receiver: Arc::new(Receiver {
                callback,
                context,
                operation,
            }),
            finished: false,
        };
        let started = session(client).and_then(|session| {
            let runtime = runtime()?;
            let work = prepare(Arc::clone(&session), Arc::clone(&reply.receiver))?;
            Ok((session, runtime, work))
        });
        let (session, runtime, work) = match started {
            Ok(started) => started,
            Err(failure) => return reply.finish(Err(failure)),
        };
        let cancel = CancellationToken::new();
        lock(&session.operations).insert(operation, cancel.clone());
        runtime.spawn(async move {
            let outcome = tokio::select! {
                biased;
                _ = session.stop.cancelled() => Err(Failure::CANCELLED),
                _ = cancel.cancelled() => Err(Failure::CANCELLED),
                outcome = AssertUnwindSafe(work).catch_unwind() => {
                    outcome.unwrap_or(Err(Failure::PANICKED))
                }
            };
            lock(&session.operations).remove(&operation);
            // The client can also stop while this polls the work, which then
            // finds its connections closed and reports that.
            let stopped = session.stop.is_cancelled();
            reply.finish(if stopped {
                Err(Failure::CANCELLED)
            } else {
                outcome
            });
        });
    }));
    operation
}

// ------------------------------------------------------------- interface ----

/// Creates a device identity: `{"result": {"certificate": "<PEM>",
/// "private_key": "<PEM>", "fingerprint": "<SHA-256 in hex>"}}`.
///
/// Create one per install and keep the whole object in the Keychain. The
/// fingerprint is what this device registers with. Free the string with
/// swarm_string_free.
#[no_mangle]
pub extern "C" fn swarm_identity_create() -> *mut c_char {
    answer(|| Identity::create().map(to_value))
}

/// Starts a client and its local proxy. `identity_json` is the object
/// swarm_identity_create made. Answers `{"result": {"client": 1}}`, the number
/// every other function takes. Free the string with swarm_string_free.
///
/// # Safety
/// `identity_json` must be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_start(identity_json: *const c_char) -> *mut c_char {
    answer(|| {
        let identity: Identity = unsafe { read_json(identity_json) }?;
        let _runtime = runtime()?.enter();
        let session = Session {
            client: Client::start(identity)?,
            operations: Mutex::default(),
            stop: CancellationToken::new(),
        };
        let client = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        lock(&SESSIONS).insert(client, Arc::new(session));
        Ok(json!({ "client": client }))
    })
}

/// Stops a client: cancels its operations, closes its connections and ends its
/// proxy. Does not wait for the callbacks that report this. Stopping a client
/// that is not running does nothing.
#[no_mangle]
pub extern "C" fn swarm_stop(client: u64) {
    let _ = catch_unwind(|| {
        let session = lock(&SESSIONS).remove(&client);
        if let (Some(session), Ok(runtime)) = (session, runtime()) {
            let _runtime = runtime.enter();
            session.stop.cancel();
            session.client.stop();
        }
    });
}

/// Opens the signaling session with the SWARM service and keeps it open. It
/// reconnects by itself. `session_json`: `{"service_url": "https://...",
/// "token": "...", "device_id": "..."}`, and optionally `"capabilities"`.
///
/// Events are `{"type": "signaling", "state": "connecting"}`, `"connected"`
/// (with `reflector_ports`, for swarm_check_network) or `"disconnected"` (with
/// the `error`, trying again shortly), and `{"type": "presence", "device_id":
/// "...", "online": true, ...}` for each server and device.
///
/// It runs until it is cancelled, replaced by another call, or refused. A
/// connection attempt under way moves on to the session that replaced it. After
/// `not_authorized` the token is no longer valid.
///
/// # Safety
/// `session_json` must be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_open_signaling(
    client: u64,
    session_json: *const c_char,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |session, receiver| {
        let config: SessionConfig = unsafe { read_json(session_json) }?;
        // Now and not in the background, so that the app's next call finds it.
        let opened = session.client.begin_signaling(config)?;
        Ok(async move {
            let emit = |event| receiver.send(json!({ "event": event }).to_string(), Vec::new());
            Err(opened.run(emit).await)
        })
    })
}

/// Connects to a server. `target_json`: `{"server_id": "...", "fingerprint":
/// "<pinned SHA-256 in hex>", "lan_address": "192.168.1.5:8543",
/// "allow_punch": true}`. `lan_address` may be left out. With `allow_punch`,
/// signaling must have been opened. It need not be connected yet.
///
/// Answers `{"result": {"server_id": "...", "route": "lan"}}`, or
/// `"forwarded"` or `"punched"`. If the server is already connected this checks
/// that it still answers. Call it again after a request fails: the server's
/// proxy URLs stay the same.
///
/// # Safety
/// `target_json` must be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_connect(
    client: u64,
    target_json: *const c_char,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |session, _| {
        let target: Target = unsafe { read_json(target_json) }?;
        let attempt = session.client.begin_connect(target)?;
        Ok(async move {
            session
                .client
                .finish_connect(attempt)
                .await
                .map(Finished::with)
        })
    })
}

/// Sends one request to a connected server. `request_json` is a `PeerRequest`,
/// at least `{"path": "/catalog/manifest"}`. The result is its response header,
/// `{"status": 200, "len": 1234, ...}`, and the callback's `body` holds the
/// response. Read media through the proxy instead: this holds the whole
/// response in memory and refuses one over 64 MiB. It waits for as long as the
/// server takes, which can be a minute for `/play`. To give up, cancel it.
///
/// # Safety
/// `server_id` and `request_json` must each be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_request(
    client: u64,
    server_id: *const c_char,
    request_json: *const c_char,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |session, _| {
        let server_id = unsafe { read_text(server_id) }?;
        let request: PeerRequest = unsafe { read_json(request_json) }?;
        Ok(async move {
            let (header, body) = session.client.request(&server_id, &request).await?;
            Ok(Finished {
                value: to_value(header),
                body,
            })
        })
    })
}

/// One home-network pairing exchange. Only private IP literals and the
/// info, begin and poll actions are accepted. Returns the server's JSON
/// object as result. The reply is untrusted until the app validates it.
///
/// # Safety
/// Both strings must be NULL or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn swarm_pair(
    client: u64,
    address: *const c_char,
    request_json: *const c_char,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |_, _| {
        let address = unsafe { read_text(address) }?;
        let request = unsafe { read_json(request_json) }?;
        Ok(async move {
            crate::pairing::exchange(&address, request)
                .await
                .map(Finished::with)
        })
    })
}

/// The URL a player opens for `path` on a server:
/// `{"result": {"url": "http://127.0.0.1:..."}}`. It holds a secret, so do not
/// log or store it. It is valid until the client stops or
/// swarm_network_changed answers `"moved"`. Free the string with
/// swarm_string_free.
///
/// # Safety
/// `server_id` and `path` must each be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_proxy_url(
    client: u64,
    server_id: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    answer(|| {
        let (server_id, path) = unsafe { (read_text(server_id)?, read_text(path)?) };
        let url = session(client)?.client.proxy_url(&server_id, &path)?;
        Ok(json!({ "url": url }))
    })
}

/// Tests what this network allows. `check_json`: `{"service_url": "https://...",
/// "reflector_ports": [443, 3478]}`. Answers `{"result": {"status": "ok"}}`,
/// `"udp_blocked"` or `"symmetric_nat"`. The last is a warning: connecting from
/// outside the home may fail on this network.
///
/// # Safety
/// `check_json` must be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_check_network(
    client: u64,
    check_json: *const c_char,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |session, _| {
        let check: NetworkCheck = unsafe { read_json(check_json) }?;
        Ok(async move {
            let status: NetworkStatus = session.client.check_network(check).await?;
            Ok(Finished::with(json!({ "status": status })))
        })
    })
}

/// Call this when the network changed or the app returned to the foreground.
/// Checks the proxy, signaling and every connection, and restores what died.
/// After a return to the foreground, keep players paused until it has answered:
/// iOS may have closed the proxy, and another app may have its port by then.
///
/// Answers `{"result": {"proxy": "ok", "servers": [{"server_id": "...",
/// "route": "lan"}]}}`, with an `error` in place of `route` for a server that
/// could not be restored. `proxy` is `"ok"`, `"moved"` (it had stopped, and is
/// back with a new port and secret: every earlier URL is refused, so ask for
/// each one again) or `"failed"` (it is not running: call this again). Expect
/// `"moved"` whenever iOS has suspended the app.
#[no_mangle]
pub extern "C" fn swarm_network_changed(
    client: u64,
    callback: SwarmCallback,
    context: *mut c_void,
) -> u64 {
    launch(client, callback, context, |session, _| {
        Ok(async move {
            let report: NetworkReport = session.client.network_changed().await;
            Ok(Finished::with(report))
        })
    })
}

/// Closes the connection to one server and forgets it. A connection attempt to
/// it that is still running is cancelled.
///
/// # Safety
/// `server_id` must be NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn swarm_disconnect(client: u64, server_id: *const c_char) {
    let _ = catch_unwind(|| {
        if let (Ok(server_id), Ok(session)) = (unsafe { read_text(server_id) }, session(client)) {
            session.client.disconnect(&server_id);
        }
    });
}

/// Cancels an operation. Its callback still runs, with `cancelled` unless it
/// had already finished. Cancelling one that is over does nothing.
#[no_mangle]
pub extern "C" fn swarm_cancel(client: u64, operation: u64) {
    let _ = catch_unwind(|| {
        if let Ok(session) = session(client) {
            if let Some(cancel) = lock(&session.operations).get(&operation) {
                cancel.cancel();
            }
        }
    });
}

/// Frees a string this library returned. NULL is allowed. Do not use it on a
/// string passed to a callback.
///
/// # Safety
/// `text` must be NULL or a string returned by a function here and not yet
/// freed.
#[no_mangle]
pub unsafe extern "C" fn swarm_string_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    type Ending = (u64, String);

    unsafe extern "C" fn record(
        context: *mut c_void,
        operation: u64,
        json: *const c_char,
        _body: *const u8,
        _body_len: usize,
    ) {
        let endings = unsafe { &*context.cast::<mpsc::Sender<Ending>>() };
        let json = unsafe { CStr::from_ptr(json) }.to_str().unwrap().to_owned();
        let _ = endings.send((operation, json));
    }

    #[test]
    fn a_panic_ends_as_an_ordinary_error() {
        let expected = envelope(Err(Failure::PANICKED));
        let answered = answer(|| panic!("a bug"));
        assert_eq!(
            unsafe { CString::from_raw(answered) }.to_str().unwrap(),
            expected
        );

        let client = 0;
        lock(&SESSIONS).insert(client, {
            let _runtime = runtime().unwrap().enter();
            let identity = Identity::create().unwrap();
            Arc::new(Session {
                client: Client::start(identity).unwrap(),
                operations: Mutex::default(),
                stop: CancellationToken::new(),
            })
        });
        let (sender, endings) = mpsc::channel::<Ending>();
        let context = Box::into_raw(Box::new(sender)).cast();
        let before = launch(
            client,
            Some(record),
            context,
            |_, _| -> Result<std::future::Ready<_>, _> { panic!("a bug before it starts") },
        );
        let during = launch(client, Some(record), context, |_, _| {
            Ok(async { panic!("a bug") })
        });
        for operation in [before, during] {
            let ending = endings.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(ending, (operation, expected.clone()));
        }
        assert!(endings.recv_timeout(Duration::from_millis(100)).is_err());
        swarm_stop(client);
        drop(unsafe { Box::from_raw(context.cast::<mpsc::Sender<Ending>>()) });
    }
}

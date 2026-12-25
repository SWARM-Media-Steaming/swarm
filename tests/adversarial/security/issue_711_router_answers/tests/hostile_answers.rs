//! Issue #711, security review. Looking for a UPnP router means asking the
//! whole home network, and any device on it may answer. "Router calls run in
//! the background with timeouts. They must never delay startup, LAN use or
//! playback." A small answer that eats gigabytes of memory does that and more.

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};
use swarm_p2p::port_mapping::{PortMapper, Router};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// Knows how much memory this process holds, and the most it ever held.
struct Counting;
static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), SeqCst) + layout.size();
        PEAK.fetch_max(held, SeqCst);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), SeqCst);
        System.dealloc(memory, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Far more than any answer of this size needs.
const ENOUGH: usize = 32 * 1024 * 1024;

/// Under 20 KB of XML: many namespaces at the top, and many elements below
/// that each inherit all of them.
fn hostile() -> String {
    let namespaces: String = (0..1000).map(|i| format!(" xmlns:n{i:x}=\"u\"")).collect();
    format!("<root{namespaces}>{}</root>", "<a/>".repeat(1000))
}

const DEVICE: &str = "<root><device><serviceList><service>\
    <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
    <controlURL>/control</controlURL><SCPDURL>/service.xml</SCPDURL>\
    </service></serviceList></device></root>";
const SERVICE: &str = "<scpd><actionList><action><name>AddPortMapping</name>\
    <argumentList></argumentList></action></actionList></scpd>";

/// A device on the home network that says it is the router and gives a hostile
/// answer to the request for `hostile_at`. Sets `asked` when it did.
async fn hostile_device(hostile_at: &'static str, asked: Arc<AtomicBool>) -> Router {
    let here = Ipv4Addr::LOCALHOST;
    let discovery = UdpSocket::bind((here, 0)).await.unwrap();
    let silent = UdpSocket::bind((here, 0)).await.unwrap(); // no PCP or NAT-PMP
    let http = TcpListener::bind((here, 0)).await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    let router = Router {
        client: here,
        mapping_server: Some(SocketAddrV4::new(here, silent.local_addr().unwrap().port())),
        discovery: SocketAddrV4::new(here, discovery.local_addr().unwrap().port()),
        trusted: vec![IpAddr::V4(here)],
        call_timeout: Duration::from_millis(250),
    };
    tokio::spawn(async move {
        let _silent = silent;
        let mut buf = [0u8; 1500];
        while let Ok((_, from)) = discovery.recv_from(&mut buf).await {
            let answer = format!(
                "HTTP/1.1 200 OK\r\nLOCATION: http://127.0.0.1:{http_port}/device.xml\r\n\r\n"
            );
            let _ = discovery.send_to(answer.as_bytes(), from).await;
        }
    });
    tokio::spawn(async move {
        while let Ok((stream, _)) = http.accept().await {
            tokio::spawn(answer(stream, hostile_at, Arc::clone(&asked)));
        }
    });
    router
}

async fn answer(mut stream: TcpStream, hostile_at: &str, asked: Arc<AtomicBool>) {
    let mut buf = [0u8; 4096];
    let len = stream.read(&mut buf).await.unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..len]).into_owned();
    let path = request.split(' ').nth(1).unwrap_or_default();
    let body = if path == hostile_at {
        asked.store(true, SeqCst);
        hostile()
    } else if path == "/device.xml" {
        DEVICE.to_string()
    } else {
        SERVICE.to_string()
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all((head + &body).as_bytes()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_small_answer_cannot_use_up_the_memory() {
    let size = hostile().len();
    assert!(size < 20_000, "the point is that it is small: {size}");
    let mut too_much = Vec::new();
    for (case, hostile_at) in [
        ("description of the device", "/device.xml"),
        ("description of the service", "/service.xml"),
        ("answer to a call", "/control"),
    ] {
        let asked = Arc::new(AtomicBool::new(false));
        let router = hostile_device(hostile_at, Arc::clone(&asked)).await;
        let mut mapper = PortMapper::new(8543, *b"twelve bytes");
        let before = HELD.load(SeqCst);
        PEAK.store(before, SeqCst);
        let started = Instant::now();
        let opened = mapper.open(&router, 8543, Duration::from_secs(3600)).await;
        let took = started.elapsed();
        let used = PEAK.load(SeqCst).saturating_sub(before);
        assert!(opened.is_err(), "{case}: nothing was opened");
        // A server that never needs the service description is fine too.
        assert!(
            asked.load(SeqCst) || hostile_at == "/service.xml",
            "{case}: the hostile answer was not used"
        );
        println!("{case}: {size} bytes took {used} bytes of memory and {took:?}");
        if used > ENOUGH {
            too_much.push(format!("{case}: {} MB", used / 1_000_000));
        }
    }
    assert!(
        too_much.is_empty(),
        "an answer of {size} bytes used up {too_much:?}; answers of 1 MB are accepted, \
         and this grows with the square of the size"
    );
}

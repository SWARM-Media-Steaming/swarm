//! How fast a player reads through the iOS library, and whether that is fast
//! enough. The client side of `throughput_server` (`swarm-p2p`), which it
//! starts. See `docs/reference/tv-throughput.md`.
//!
//! ```text
//! cargo build --release -p swarm-p2p --example throughput_server
//! cargo run --release -p swarm-mobile --example throughput_check
//! ```

use std::process::Stdio;
use std::time::Instant;
use swarm_mobile::client::{Client, Identity, Target};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::Command;

/// Added round trip in ms, and the least a player must get in Mbps: a 4K film
/// near home, a 1080p one from far away. Well below what one computer reaches,
/// because shared CI machines vary, but above what a receive window that is too
/// small allows (17 Mbps at 100 ms was the Fire TV's old limit).
const CHECKS: [(u32, f64); 3] = [(0, 80.0), (20, 40.0), (100, 25.0)];
/// About one HLS segment.
const RESPONSE_BYTES: usize = 2_500_000;
const RESPONSES: usize = 20;
const RUNS: usize = 3;

type Failure = Box<dyn std::error::Error>;

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut slow = false;
    println!("added round trip | plain TCP | through the library");
    for (delay_ms, minimum) in CHECKS {
        let measured = measure(delay_ms).await?;
        let verdict = if measured.library < minimum {
            "TOO SLOW"
        } else {
            "ok"
        };
        slow |= measured.library < minimum;
        println!(
            "{delay_ms:>13} ms | {:>4.0} Mbps | {:>4.0} Mbps, needs {minimum:.0}: {verdict}",
            measured.tcp, measured.library,
        );
    }
    if slow {
        return Err("reading through the library is too slow".into());
    }
    Ok(())
}

struct Measured {
    /// Without the added delay, so the most this computer could do.
    tcp: f64,
    library: f64,
}

async fn measure(delay_ms: u32) -> Result<Measured, Failure> {
    let identity = Identity::create().map_err(|failure| failure.message)?;
    let server = std::env::current_exe()?.with_file_name("throughput_server");
    let mut server = Command::new(server)
        .args([
            "--allow",
            &identity.fingerprint,
            "--delay-ms",
            &delay_ms.to_string(),
        ])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("build throughput_server first: {error}"))?;
    let mut ready = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut ready)
        .await?;
    let field = |name: &str| {
        ready
            .split_whitespace()
            .find_map(|word| word.strip_prefix(name))
    };
    let address = field("addr=").ok_or("no address")?.to_owned();

    let client = Client::start(identity).map_err(|failure| failure.message)?;
    let target = Target {
        server_id: "bench".into(),
        fingerprint: field("fingerprint=").ok_or("no fingerprint")?.into(),
        lan_address: Some(address.clone()),
        allow_punch: false,
    };
    client
        .connect(target)
        .await
        .map_err(|failure| failure.message)?;
    let path = format!("/bytes/{RESPONSE_BYTES}");
    let url = client
        .proxy_url("bench", &path)
        .map_err(|failure| failure.message)?;
    let (proxy, target) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let request = format!("GET /{target} HTTP/1.1\r\n\r\n");

    // One lost packet can halve a run, so the best of a few says more about
    // the library than their average.
    let mut library = 0f64;
    for _ in 0..RUNS {
        library = library.max(read_all(proxy, &request).await?);
    }
    let tcp = read_all(&address, &format!("{RESPONSE_BYTES}\n")).await?;
    client.stop();
    Ok(Measured { tcp, library })
}

/// Reads one response after another, as a player does, in Mbps.
async fn read_all(address: &str, request: &str) -> Result<f64, Failure> {
    let started = Instant::now();
    let mut buffer = vec![0; 256 * 1024];
    let mut total = 0;
    for _ in 0..RESPONSES {
        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(request.as_bytes()).await?;
        let before = total;
        loop {
            match stream.read(&mut buffer).await? {
                0 => break,
                read => total += read,
            }
        }
        if total - before < RESPONSE_BYTES {
            return Err("a response was cut short".into());
        }
    }
    Ok(total as f64 * 8.0 / 1e6 / started.elapsed().as_secs_f64())
}

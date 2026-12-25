# TV transport throughput

How fast the Fire TV app can pull media from a server, what has limited it, and
how to measure it. See issue #642.

## What limited it

The server can only send one stream window of unread data before it has to wait
for the app to say it has read some. kwik's default window is 250 KB and each
HLS segment is one stream, so a segment moved at no more than 250 KB per round
trip: about 17 Mbps at 100 ms. The app now asks for 2 MiB per stream and a
socket receive buffer to match. Encryption, peer pinning and the server's QUIC
settings are unchanged, and an older app keeps its old limit.

The wider window lets a few responses fill the server's send window, where a
blocked write is not told that the app dropped its response. The server now
watches for that itself. A server without this change can leave dropped
responses stuck, until the app reconnects, when five or more large ones run at
once.

## Bench measurements

One computer, loopback, a Java runtime instead of a TV, 20 responses of 2.5 MB
through the loopback proxy, with the round-trip time added by a relay:

| Added round trip | Before | After |
|---|---|---|
| 0 ms | 210-230 Mbps | 190-480 Mbps (varies with machine load) |
| 20 ms | 70 Mbps | 45-185 Mbps |
| 100 ms | 17 Mbps | 70 Mbps |

The low 20 ms results come from a single lost packet making the server back off.
A 250 KB window never sent enough at once to lose one.

At 100 ms, a few proxied runs (3 of 20) measured about 23 Mbps instead of 74,
both with and without the server change below. The cause is not known.

## Field report

On 2026-12-22, after the change above, the maintainer reported "no more
stuttering" and asked to close the follow-up (issue #661). The report did not
give the movie, the app and server versions, the network or any speed figures.
It supports the window being the cause of the stutter, but does not measure it.

## Not yet measured on a TV

The bench figures show the window limit, not what a Fire TV can do. No plain
network baseline, on-device throughput, CPU or garbage collection figures have
been taken. If stuttering returns, run the on-device benchmark below first. It
answers two open questions:

- Whether the TV reaches 40 Mbps on a wired network. The server prints each
  connection's round-trip time, which says how close the window is to mattering.
- Whether CPU becomes the next limit. kwik allocates about 9-11 bytes on the
  heap for each byte received, inside the library, and on a Fire TV its receive
  and send threads already used about 0.9 of a core below 18 Mbps. Sending
  fewer acknowledgements was tried and saved too little to keep.

## The iOS library

`throughput_check` of `swarm-mobile` measures the iPhone and iPad library the
same way: 20 responses of 2.5 MB read through its loopback proxy, best of three
runs. It fails when a player would get too little, and CI runs it whenever the
library changes.

| Added round trip | Measured on one computer | Must reach |
|---|---|---|
| 0 ms | 1300-1450 Mbps | 80 Mbps |
| 20 ms | 270 Mbps | 40 Mbps |
| 100 ms | 63 Mbps | 25 Mbps |

The library dials with the server's own QUIC settings. Their 1.25 MB stream
window allows 100 Mbps at 100 ms, so they suit a client and were not changed.
These figures say nothing yet about a real iPhone or a real network.

## Measuring

The server side is the `throughput_server` example of `swarm-p2p`. It uses the
media server's own QUIC settings and also serves plain TCP, the network
baseline. No media or running media server is needed.

On this computer:

```sh
cargo build --release -p swarm-p2p --example throughput_server
cd clients/tv-android
SWARM_BENCH_DELAY_MS=100 ./gradlew :core:throughputBench
```

`SWARM_BENCH_SEGMENTS` sets the number of responses and
`SWARM_BENCH_JFR=<file>` records a CPU and allocation profile.

For the iOS library, also on this computer:

```sh
cargo build --release -p swarm-p2p --example throughput_server
cargo run --release -p swarm-mobile --example throughput_check
```

On a Fire TV connected with `adb`:

```sh
./scripts/tests/tv_throughput_bench.sh <tv-adb-serial> <this-computer-lan-ip>
```

It installs the optimized `uat` app in place and reports TCP, QUIC and proxied
QUIC speed with CPU time, allocation and garbage collections. Run it with the
computer wired and again on Wi-Fi to separate the two. If TCP is fast and QUIC
is slow with the TV's CPU busy, the limit is in the app; profile it with Android
Studio or `simpleperf` while the benchmark runs with more segments.

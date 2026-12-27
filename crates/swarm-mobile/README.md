# swarm-mobile

SWARM's connection code as a library for the iPhone and iPad app: device
identity, signaling, connecting to a server (LAN, forwarded port or hole punch)
and the local proxy a video player reads through. It is the media server's own
Rust code (`swarm-p2p`, `swarm-connect`, `swarm-stun-client`) behind a few C
functions, which Swift and Kotlin/Native can both call.

## Interface

The generated header `SwarmMobile.h` documents every function and its JSON.
[`src/ffi.rs`](src/ffi.rs) is where it comes from.

| Function | What it does |
|---|---|
| `swarm_identity_create` | A new certificate, key and fingerprint, for the app to keep in the Keychain |
| `swarm_start`, `swarm_stop` | A client with that identity, and its proxy |
| `swarm_open_signaling` | Stays connected to the SWARM service, and reports presence and connection state |
| `swarm_connect`, `swarm_disconnect` | A server, over `lan`, `forwarded` or `punched` |
| `swarm_pair` | One LAN pairing request (info, begin or poll) to a private IP, with a five-second deadline |
| `swarm_request` | One small request, such as the catalog |
| `swarm_proxy_url` | The URL a player opens for a path on a server |
| `swarm_check_network` | `ok`, `udp_blocked` or `symmetric_nat` (a warning, not a failure) |
| `swarm_network_changed` | Checks everything and restores what died. Call it when the network changes and when the app returns to the foreground |
| `swarm_cancel` | Ends one operation early |
| `swarm_string_free` | Frees a string that a function returned |

Functions that take time return an operation number at once and report to a
callback, on a thread of the library's own. Each ends with exactly one `result`
or `error`, whatever happens to it. A panic inside the library ends as an
`internal` error.

A server keeps its proxy URLs through reconnects and network changes. They
change when the proxy itself had stopped, which is what iOS does to it when it
suspends the app. `swarm_network_changed` then answers `"proxy": "moved"`, and
the app has to ask for every URL again.

| Error code | Meaning |
|---|---|
| `offline` | No usable network |
| `service_unreachable` | The SWARM service cannot be reached, or signaling was not opened |
| `server_offline` | The SWARM service says the server is offline, or a server reached only on the home network did not answer |
| `no_answer` | Nothing came back from a server that may well be running |
| `udp_blocked` | The reflector gave no answer |
| `network_blocked` | The server answered but no path worked |
| `not_authorized` | The server or service refused this device |
| `identity_mismatch` | The server's certificate is not the pinned one. Never retry around this |
| `cancelled` | Cancelled by the app |
| `internal` | Anything else, such as input the library cannot use |

## Security

- The proxy listens on `127.0.0.1` and refuses any request without a random
  secret, new for each client. The secret is part of the URL, so do not log URLs.
- While the app is suspended, another app can take the proxy's port, and a player
  that goes on would send it the secret. That app can let go of the port again
  without a trace, so a proxy that had stopped always comes back with a new port
  and a new secret, and the old one opens nothing.
- After a return to the foreground, keep players paused until
  `swarm_network_changed` has answered. A player that goes on before that may be
  talking to the other app.
- The service URL must be `https`, except for a service on the local network.
- The library writes no logs and no files. Error messages are fixed text.

## Building

CI builds the framework when this crate or one below it changes, calls it on a
simulator, and keeps it for 14 days as the `SwarmMobile` artifact of the
[iOS library workflow](../../.github/workflows/ios-library.yml). On a Mac with
Xcode:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
scripts/build_ios_framework.sh --smoke-test
```

The result is `target/ios/SwarmMobile.xcframework`, for iOS 16 and later. It is
a static framework, so Kotlin/Native also has to link `iconv` (`-liconv`). Swift
does that by itself. The framework is never committed.

The tests need no Mac, but they do need Postgres, like the other tests that run
the SWARM service (`SWARM_TEST_DATABASE_URL`):

```sh
cargo test -p swarm-mobile
```

For speed, see [throughput](../../docs/reference/tv-throughput.md).

## App Store

- `ThirdPartyLicenses.txt`, built next to the framework, is for the app to show.
- The framework has a privacy manifest. The library collects nothing. Its one
  "required reason" API is `fstat`, which the Rust standard library can call.
  Choose *Embed & Sign* so that the manifest reaches the app, or copy its entry
  into the app's own manifest.
- Only public system APIs are used.
- SWARM is GPL-3.0-or-later, and the App Store's terms add restrictions that the
  GPL does not allow. Publishing there needs the agreement of everyone who holds
  copyright in the code. That is a decision for before the first release.

## Network limits

- The server and reflector use IPv4. The mobile initiator supports /96 NAT64
  on DNS64 networks. It discovers the prefix using ipv4only.arpa, translates
  public candidates and keeps the original IPv4 address in its offer. Other
  prefixes and networks blocking UDP can prevent remote access and demo playback.
- Nothing here has run on a real iPhone.

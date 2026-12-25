# Platform notes — iPhone and iPad (iOS)

There is no app yet. Its screens and rules are already shared code in `clients/mobile/shared`
(see [Android phones and tablets](android-mobile.md)). The other part that exists is its
networking library, `crates/swarm-mobile`: the media server's own Rust connection code behind a
small C interface, built as `SwarmMobile.xcframework`. Start with that crate's README for the
interface, error codes, build and App Store notes.

**The Android phone and tablet app is the reference.** The iPhone and iPad app must match it as
closely as possible, by using the same shared screens and rules. See the
[mobile parity rule](../../../../rules/mobile-parity.md).

## Portable-concept ↔ platform-primitive map

Only what the library settles. Fill in the rest when the app is started.

| Portable concept | iOS primitive |
|---|---|
| Device identity | `swarm_identity_create`; the app keeps the JSON in the Keychain |
| Transport (LAN and remote) | `swarm_connect` over QUIC with the same certificate pinning as Fire TV |
| Signaling and presence | `swarm_open_signaling`, which reconnects by itself |
| Media→player bridge | `swarm_proxy_url`, the Rust port of Fire TV's `PeerLoopbackProxy` |
| Small requests (catalog, `/play`, likes) | `swarm_request` |

## Hard platform facts

- **Apple's Network framework does not fit.** SWARM has to start QUIC on the same UDP socket that
  punched the hole, and Network.framework does not take an existing socket. kwik (Fire TV) needs
  a Java runtime. That leaves `quinn`, which the server already uses this way.
- **iOS closes sockets while an app is suspended**, the proxy's listener and the QUIC socket
  included. Call `swarm_network_changed` on every return to the foreground and on every
  `NWPathMonitor` change. If the proxy had died it answers `"moved"`: port and secret are new, so
  give every player a new URL and seek it back to where it was. The proxy never comes back under
  its old URL, because another app may have held the port meanwhile and been sent the secret.
  Keep players paused until it has answered, or they may talk to that app.
- **The proxy is not private by being on `127.0.0.1`.** Other apps can reach it, which is why
  every URL has a secret in it.
- **LAN addresses are refused until the user allows local network access**
  (`NSLocalNetworkUsageDescription`). Until then sending to one fails at once. The library then
  goes on with the other addresses instead of giving up.
- **There is always some network interface.** iOS keeps link-local addresses on interfaces that
  are not connected to anything, so "has an address" does not mean "is online". The library
  ignores link-local and VPN addresses when it decides on `offline`.
- **An unanswered dial is not an answer.** A server that refuses a device says so only after the
  TLS 1.3 handshake looks finished to the client, so the library asks for the catalog
  thumbprint before it reports a connection.

## Not verified on a device yet

- Suspend and resume, a change between Wi-Fi and cellular, and playback through the proxy.
- Networks with only IPv6 (hole punching is IPv4 only), which App Store review tests.
- Whether AVPlayer needs `NSAllowsLocalNetworking` for the proxy's plain `http` URLs.

# Platform notes — iPhone and iPad (iOS)

The iPhone and iPad app lives in `clients/mobile` (#740). It uses the same
Compose pages, state and playback rules as Android. See the
[install guide](../../../../../docs/mobile-install/README.md) and the
[SwarmMobile interface](../../../../../crates/swarm-mobile/README.md).
The Xcode project builds for Apple silicon, iOS 16 and later.

**The Android phone and tablet app is the reference.** The iPhone and iPad app must match it as
closely as possible, by using the same shared screens and rules. See the
[mobile parity rule](../../../../rules/mobile-parity.md).

## Portable-concept ↔ platform-primitive map

| Portable concept | iOS primitive |
|---|---|
| Device identity | `swarm_identity_create`; the app keeps the JSON in the Keychain |
| Transport (LAN and remote) | `swarm_connect` over QUIC with the same certificate pinning as Fire TV |
| Signaling and presence | `swarm_open_signaling`, which reconnects by itself |
| Media→player bridge | `swarm_proxy_url`, the Rust port of Fire TV's `PeerLoopbackProxy` |
| Small requests (catalog, `/play`, likes) | `swarm_request` |
| Home pairing | `swarm_pair` sends a bounded NDJSON line to a private IP |
| Local discovery | Bonjour, resolving the peer and pairing ports from TXT |
| Path changes | NWPathMonitor for notifications only |
| REST | Ephemeral URLSession, HTTPS without redirects |
| Storage | Keychain after first unlock, this device only. UserDefaults for settings and a file cache for catalogs |
| Video | AVPlayerLayer in a Compose UIKitView with the shared controls |
| Music | AVQueuePlayer, AVAudioSession and MPRemoteCommandCenter |
| Captions | AVMediaSelectionGroup or a timed WebVTT label over the picture, cut at 500 Unicode scalars because a long run of emoji freezes the main thread |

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

## Implementation notes

- The Swift shell owns the C callback context until the terminal reply. Copy
  JSON and body bytes before returning, then dispatch to the main queue.
- Detach items during a proxy check. Paused players can still buffer. Rebuild
  the current and queued items, artwork and captions using fresh URLs, keeping
  the position and play intent. A later check supersedes an earlier one.
- Keep the proxy URL out of Now Playing, settings, reports and logs. Share
  title, artist, artwork and playback state with the system.
- Advertise MP4, HLS, H.264 High 4.1, AAC and MP3. MKV needs HLS. The shared
  mobile data setting further restricts the negotiated profile.
- Anyone on the network can announce a server. Read its TXT record with
  `CFNetServiceCreateDictionaryWithTXTData`. `NetService.dictionary` closes the
  app on a key without a value.
- iOS keeps the Keychain when the app is removed but deletes its settings, and
  Kid Mode with them. A missing marker in the settings means a new installation,
  which gets a new identity, so servers have to approve it again.
- iOS stops an app built with the iOS 27 SDK at launch unless it uses scenes.
  The app and its page belong to the process, because iOS can drop the scene
  while music plays.
- For Xcode 27.3, keep the launch storyboard's tools and plug-in versions.
  AppKit needs a 32-bit pixel stride for the opaque RGB icon.
- The framework build resolves Cargo and rustc through rustup. A Homebrew
  compiler earlier on PATH may lack both iOS targets.
- In the foreground test, let the main dispatcher start each check before
  delivering a reply. A second network change cancels the first check.
- Sign simulator builds with the identity `-`. The Keychain refuses an app
  built with `CODE_SIGNING_ALLOWED=NO`.
- Local network denial can appear as Bonjour policy denied. Keep the service
  code available when configured. Use the generic iPhone or iPad name so no
  entitlement for a personal device name is needed.
- On IPv6-only networks the HTTPS and WSS service uses DNS. The Rust client
  supports DNS64 with a /96 NAT64 prefix, using the translated public
  candidates and the same UDP socket for reflection, punching and QUIC.
  A network without usable translation or with blocked UDP can prevent
  remote and demo playback. There is no relay. The app reports a connection
  failure. The server and reflector still speak IPv4.

## Titles still being converted

AVPlayer treats a growing HLS playlist as live and starts at its end.
`Player.swift` seeks every item once it is ready, without first asking whether
it is growing, and sends it back if it jumps ahead while opening. iOS 26 and
macOS 26 (CI) needed this; 27 did not, so a local pass does not prove it.

## Not verified on a device yet

- Suspend and resume, a change between Wi-Fi and cellular, and playback through the proxy.
- Networks with only IPv6, including the DNS64 path used for App Review.
- AVPlayer over plain HTTP on the numeric loopback address with default ATS.

---
paths:
  - "clients/**"
  - "apps/server/**"
  - "apps/stun-server/**"
  - "crates/**"
---

# Every device works at home and away

A device approved for a server must reach it from the home network and from
anywhere else over the internet, with the SWARM service
(`stun.swarm-media.tv`) helping the two find each other. This holds for every
client: Fire TV, Roku, Android, iPhone, iPad and any added later.

- **Approved once, works everywhere.** It never matters where the device was
  when it was approved, or whether its code came from the SWARM service or from
  a server on its own network. Nobody pairs a second time to watch away from home.
- **Same features both ways.** Browsing, playback, music, subtitles and saved
  positions work on either route. Home is preferred when both work, and moving
  between networks needs no action from the viewer.
- **A feature is not done until both routes work**, each with an automated test.
  "It works on my network" covers one of them.
- **The platform decides how, not whether.** A client that can't use the QUIC
  connection, such as Roku, needs another secure route. Record it in the
  [feature inventory](../skills/swarm-client-platform-knowledge/references/feature-inventory.md).
- **Never weaken security to get there.** Away from home, every connection is
  encrypted, the server's identity is verified, and only an approved device gets
  in. Pairing, settings and plain HTTP stay on the home network.
- **Media goes directly between the device and the server.** The SWARM service
  only introduces them. There is no relay; adding one is the owner's decision,
  because it carries everyone's video traffic.
- **Some networks block direct connections.** Then say so in plain words and
  offer a way to try again. That is a limit of the network, not a reason to leave
  the route out.

If a client can't do this yet, it is a gap: record it in the feature inventory
and open an issue.

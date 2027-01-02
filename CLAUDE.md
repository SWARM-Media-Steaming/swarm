# SWARM

SWARM serves a user's existing media library from the desktop app to paired
devices. The clients are Fire TV (`clients/tv-android`), Roku (`clients/tv-roku`)
and Android, iPhone and iPad (`clients/mobile`). The public landing page lives
in `deploy/landing/site` and the signaling and reflector service lives in
`apps/stun-server`.

- For the public site, STUN, DNS, or deployment pipeline, use the
  [DigitalOcean deployment skill](.claude/skills/swarm-digitalocean-deployment/SKILL.md).
  The same skill covers the public demo server droplet and its content
  pipeline in `deploy/demo` ([runbook](deploy/demo/README.md)).
- SWARM Server ships for macOS, Windows and Linux. Every change to
  `apps/server` or `crates` must work on all three, as the
  [desktop portability rule](.claude/rules/desktop-portability.md) says. Read it
  before you start, and say which systems you did not test.
- For the phone and tablet app, start with its [README](clients/mobile/README.md).
  Android shares `clients/tv-android/core` and `android-shared` with Fire TV, so test
  both Android apps after changing either. The iOS build and simulator tests
  run separately in `ios-library.yml`. To put it on a phone, see
  [install on a phone](docs/mobile-install/README.md).
- The iPhone and Android apps are one app. Keep them as close as possible and
  change both together, as the [mobile parity rule](.claude/rules/mobile-parity.md)
  says.
- Every device must work at home and away over the internet, whatever app it runs,
  as the [works anywhere rule](.claude/rules/works-anywhere.md) says.
- Before changing the Fire TV app, its listing or its release file, read the
  [Amazon Appstore rules](.claude/rules/amazon-appstore.md). For the Roku app,
  read the [Roku store rules](.claude/rules/roku-store.md). When you find another
  rule of either store, add it to that file in the same change.
- For accounts, enrollment and telemetry, follow the
  [managed platform architecture](docs/reference/platform-architecture.md).
  Keep central service calls out of the media request path.
- For moving a server between computers, follow the
  [server move reference](docs/reference/server-move.md).
- For slow streaming to a TV, measure with the
  [TV transport throughput reference](docs/reference/tv-throughput.md) before
  changing QUIC settings.
- Follow the [public site conventions](.claude/rules/swarm-public-site.md) for
  download links, articles about Plex compatibility, and ChompWorks branding.
- [Desktop UI conventions](.claude/rules/ui-design-system.md) and
  [release versioning](.claude/rules/versioning.md) apply within their own
  areas. Follow the existing test-suite skills when working with closed-loop
  tests.

# App Store Connect draft

## Privacy answers

The app collects data for app functionality when using the SWARM service or
the demo. No tracking, ads, purchases or app accounts. No advertising ID or
cross-app data sharing. The service and demo use DigitalOcean for hosting.

| Data type | Linked to the device | Purpose |
| --- | --- | --- |
| Identifiers → Device ID | Yes | A device fingerprint identifies the approved installation. |
| Other Data | Yes | Device name, platform, app version, network address and last connection time support pairing and discovery. |
| Usage Data → Product Interaction | Yes | The optional public demo handles the titles browsed and played there. |

SWARM does not use network addresses to infer location. Personal library
contents, likes and problem reports stay between the viewer and their own
server. Kid Mode and watch progress stay on the device. A home pairing
exchanges the device name and certificate fingerprint over the local network,
then uses encrypted QUIC for media. The service never receives the private key.
See the [privacy policy](https://swarm-media.tv/privacy/).

## Export compliance

The app uses standard encryption beyond Apple’s operating system, including
the Rust TLS 1.3 and QUIC implementations for mutual authentication and
encrypted media. Answer **Yes** to the use of encryption, select standard
algorithms implemented outside the operating system, and keep
`ITSAppUsesNonExemptEncryption` true. Complete the export questionnaire
and obtain any required documentation for the countries of distribution
before submission. No export approval code is supplied in this draft.

## Before submission

Confirm the published privacy policy, demo availability and export answers.
The GPL-3.0-or-later licence also requires agreement from the copyright
holders for distribution under the App Store’s terms. No upload is part of
the build or test workflow.

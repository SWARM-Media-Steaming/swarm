# Google Play data safety answers (draft)

Google asks what leaves the phone and reaches us or others. What goes only between
the phone and the owner's own server is encrypted end to end, and we cannot read it.
Google does not count that as collected.

The public demo is different: we run that server, so what someone does there reaches
us. The answers below cover both.

Check these against the [privacy policy](https://swarm-media.tv/privacy/) and the current
form before sending them. Change both when the app starts sending something new.

## Overview

| Question | Answer |
| --- | --- |
| Does the app collect or share any of the required data types? | Yes, collects |
| Is all collected data encrypted in transit? | Yes |
| Can people create an account in the app? | No |
| Can people ask for their data to be deleted? | Yes: remove the server in the app, or write to support@swarm-media.tv. Demo details are deleted about 7 days after the device was last seen |
| Is any data shared with third parties? | No. DigitalOcean hosts the service for us |
| Is data used for advertising or tracking? | No |

## Data types

| Type | What it is | When | Required | Purpose |
| --- | --- | --- | --- | --- |
| Device or other IDs | A random ID made at install, the fingerprint of the app's security key, and the device name, which the viewer can change | Adding a server with a code from SWARM, connecting away from home, and the demo | Yes, for those features | App functionality |
| App interactions | What is browsed and played on the demo server, and likes there | Demo only | Optional | App functionality |

The service also sees the device's IP address and when it last connected, which it needs
to connect two devices. It does not use the address to work out where someone is, so
Location is not declared.

**Not collected:** name, email, payment details, contacts, photos, files, messages,
location, advertising ID.

## Good to know when answering

- **Pairing on the home network** sends the device name and the fingerprint of its key
  straight to the owner's computer without encryption. They stay on that network and never
  reach us. After pairing, everything between the two is encrypted.
- **Problem reports go to the owner's own server**, not to us, so Diagnostics is not
  declared. The app sends none about the demo.
- **Kid Mode** settings and the PIN stay on the phone.
- **Target audience:** adults and teenagers. The app is not designed for children. Kid Mode
  is a control for parents.

//! Passkey (WebAuthn) relying party and the automatic passkey names.
//!
//! All verification is done by `webauthn-rs`; nothing here checks a signature,
//! origin or challenge by hand. The relying party is built once per router
//! from [`PasskeyConfig`] and handed to the passkey routes as an extension,
//! so an unusable configuration turns the feature off without touching the
//! rest of the service.

use crate::config::PasskeyConfig;
use crate::error::{ApiResult, AppError};
use std::sync::Arc;
use webauthn_rs::prelude::{Uuid, Webauthn, WebauthnBuilder};

/// The service's passkey relying party, or nothing when passkeys are off.
#[derive(Clone, Default)]
pub struct Passkeys(Option<Arc<Webauthn>>);

impl Passkeys {
    pub fn new(config: Option<&PasskeyConfig>) -> Self {
        let Some(config) = config else {
            return Self(None);
        };
        // Subdomains and other ports stay refused: the accepted origin is
        // exactly the public URL's.
        let webauthn = WebauthnBuilder::new(&config.rp_id, &config.origin)
            .and_then(|builder| builder.rp_name("SWARM").build());
        match webauthn {
            Ok(webauthn) => Self(Some(Arc::new(webauthn))),
            Err(_) => {
                tracing::warn!("passkeys are off: the passkey domain does not match the public URL");
                Self(None)
            }
        }
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub fn require(&self) -> ApiResult<&Webauthn> {
        self.0
            .as_deref()
            .ok_or_else(|| AppError::not_found("passkeys are not available on this service"))
    }
}

/// Passkey providers recognised by the id (AAGUID) they put in a new passkey.
/// From the community list at github.com/passkeydeveloper/passkey-authenticator-aaguids.
const PROVIDERS: &[(&str, &str)] = &[
    ("fbfc3007-154e-4ecc-8c0b-6e020557d7bd", "iCloud Keychain"),
    ("dd4ec289-e01d-41c9-bb89-70fa845d4bf2", "iCloud Keychain"),
    ("ea9b8d66-4d01-1d21-3ce4-b6b48cb575d4", "Google Password Manager"),
    ("adce0002-35bc-c60a-648b-0b25f1f05503", "Chrome on Mac"),
    ("771b48fd-d3d4-4f74-9232-fc157ab0507a", "Edge on Mac"),
    ("08987058-cadc-4b81-b6e1-30de50dcbe96", "Windows Hello"),
    ("9ddd1817-af5a-4672-a2b9-3e3dd95000a9", "Windows Hello"),
    ("6028b017-b1d4-4c02-b4b3-afcdafc96bb2", "Windows Hello"),
    ("d3452668-01fd-4c12-926c-83a4204853aa", "Microsoft Password Manager"),
    ("53414d53-554e-4700-0000-000000000000", "Samsung Pass"),
    ("bada5566-a7aa-401f-bd96-45619a55120d", "1Password"),
    ("d548826e-79b4-db40-a3d8-11116f7e8349", "Bitwarden"),
    ("531126d6-e717-415c-9320-3d9aa6981239", "Dashlane"),
    ("b84e4048-15dc-4dd0-8640-f4f60813c8af", "NordPass"),
    ("0ea242b4-43c4-4a1b-8b17-dd6d0b6baec6", "Keeper"),
    ("f3809540-7f14-49c1-a8b3-8f813b225541", "Enpass"),
    ("50726f74-6f6e-5061-7373-50726f746f6e", "Proton Pass"),
    ("fdb141b2-5d84-443e-8a35-4698c205a502", "KeePassXC"),
    ("b78a0a55-6ef8-d246-a042-ba0f6d55050c", "LastPass"),
    ("b35a26b2-8f6e-4697-ab1d-d44db4da28c6", "Zoho Vault"),
];

/// The provider id inside a registration's attestation object. Only used to
/// name the passkey, after `webauthn-rs` has verified the registration.
fn provider_id(attestation_object: &[u8]) -> Option<Uuid> {
    use serde_cbor_2::Value;
    let Value::Map(map) = serde_cbor_2::from_slice(attestation_object).ok()? else {
        return None;
    };
    let Value::Bytes(auth_data) = map.get(&Value::Text("authData".into()))? else {
        return None;
    };
    // Authenticator data: RP ID hash (32), flags (1), counter (4), then the
    // provider id when the attested-credential flag is set.
    if auth_data.len() < 53 || auth_data[32] & 0x40 == 0 {
        return None;
    }
    Uuid::from_slice(&auth_data[37..53]).ok()
}

fn browser_and_system(user_agent: &str) -> (Option<&'static str>, Option<&'static str>) {
    let has = |needle: &str| user_agent.contains(needle);
    // Order matters: Edge and Opera also say "Chrome", and Chrome says "Safari".
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some("Edge")
    } else if has("OPR/") {
        Some("Opera")
    } else if has("Firefox/") || has("FxiOS/") {
        Some("Firefox")
    } else if has("Chrome/") || has("CriOS/") {
        Some("Chrome")
    } else if has("Safari/") {
        Some("Safari")
    } else {
        None
    };
    let system = if has("iPhone") {
        Some("iPhone")
    } else if has("iPad") {
        Some("iPad")
    } else if has("Android") {
        Some("Android")
    } else if has("Windows") {
        Some("Windows")
    } else if has("CrOS") {
        Some("ChromeOS")
    } else if has("Mac OS X") || has("Macintosh") {
        Some("Mac")
    } else if has("Linux") {
        Some("Linux")
    } else {
        None
    };
    (browser, system)
}

/// Name a new passkey: the passkey provider when known, otherwise the browser
/// and system it was created in. The name is always built from fixed words,
/// never copied from the request.
pub fn automatic_name(attestation_object: &[u8], user_agent: &str) -> String {
    let provider = provider_id(attestation_object).and_then(|id| {
        let id = id.hyphenated().to_string();
        PROVIDERS.iter().find(|(known, _)| *known == id).map(|(_, name)| *name)
    });
    if let Some(provider) = provider {
        return provider.to_string();
    }
    match browser_and_system(user_agent) {
        (Some(browser), Some(system)) => format!("{browser} on {system}"),
        (Some(browser), None) => browser.to_string(),
        (None, Some(system)) => format!("Passkey on {system}"),
        (None, None) => "Passkey".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal attestation object: `{"authData": <bytes>}` with the
    /// attested-credential flag and the given provider id.
    fn attestation_with(provider: &str) -> Vec<u8> {
        let mut auth_data = vec![0u8; 32];
        auth_data.push(0x45);
        auth_data.extend([0u8; 4]);
        auth_data.extend(Uuid::parse_str(provider).unwrap().as_bytes());
        let mut map = std::collections::BTreeMap::new();
        map.insert(
            serde_cbor_2::Value::Text("authData".into()),
            serde_cbor_2::Value::Bytes(auth_data),
        );
        serde_cbor_2::to_vec(&serde_cbor_2::Value::Map(map)).unwrap()
    }

    #[test]
    fn passkeys_are_named_after_the_provider_or_the_browser_and_system() {
        const CHROME_WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
        const SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";
        const EDGE_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
        const FIREFOX_LINUX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";
        let unknown = attestation_with("00000000-0000-0000-0000-000000000000");
        for (label, attestation, user_agent, expected) in [
            ("known provider", attestation_with("fbfc3007-154e-4ecc-8c0b-6e020557d7bd"), CHROME_WINDOWS, "iCloud Keychain"),
            ("unknown provider", unknown.clone(), CHROME_WINDOWS, "Chrome on Windows"),
            ("phone", unknown.clone(), SAFARI_IPHONE, "Safari on iPhone"),
            ("Edge is not Chrome", unknown.clone(), EDGE_MAC, "Edge on Mac"),
            ("Firefox", unknown.clone(), FIREFOX_LINUX, "Firefox on Linux"),
            ("unreadable attestation", b"not cbor".to_vec(), CHROME_WINDOWS, "Chrome on Windows"),
            ("nothing to go on", unknown, "<script>alert(1)</script>", "Passkey"),
        ] {
            assert_eq!(automatic_name(&attestation, user_agent), expected, "{label}");
        }
    }
}

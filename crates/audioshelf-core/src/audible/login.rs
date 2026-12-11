//! Browser sign-in: build Amazon's OAuth (PKCE) URL, then read the
//! authorization code from the address the user pastes back.
//!
//! The user signs in in their own browser, so passwords, 2FA, CAPTCHAs and
//! approval prompts are all handled by Amazon's page; this app never sees them.

use super::{
    locale::{Hosts, Marketplace},
    AudibleError,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{distributions::Alphanumeric, Rng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Device type of "Audible for iPhone", which this app registers as.
pub const DEVICE_TYPE: &str = "A2CZJZGLK2JJVM";

/// How long a started sign-in waits for the pasted address.
pub const LOGIN_TTL_MS: i64 = 20 * 60 * 1000;

const CODE_PARAM: &str = "openid.oa2.authorization_code";

/// A sign-in waiting for the user to paste the final address back.
#[derive(Clone, Serialize, Deserialize)]
pub struct PendingLogin {
    pub country_code: String,
    pub with_username: bool,
    pub serial: String,
    pub code_verifier: String,
    pub url: String,
    pub created_ms: i64,
}

impl std::fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLogin")
            .field("country_code", &self.country_code)
            .field("with_username", &self.with_username)
            .finish_non_exhaustive()
    }
}

pub fn start(
    m: &Marketplace,
    hosts: &Hosts,
    with_username: bool,
    now_ms: i64,
) -> Result<PendingLogin, AudibleError> {
    if with_username && !m.supports_username_login() {
        return Err(AudibleError::UsernameLoginUnsupported);
    }
    let serial = device_serial();
    let code_verifier = code_verifier();
    let url = oauth_url(m, hosts, with_username, &serial, &code_verifier);
    Ok(PendingLogin {
        country_code: m.country_code.to_owned(),
        with_username,
        serial,
        code_verifier,
        url,
        created_ms: now_ms,
    })
}

pub fn device_serial() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(40)
        .map(char::from)
        .collect()
}

pub fn client_id(serial: &str) -> String {
    hex::encode(format!("{serial}#{DEVICE_TYPE}"))
}

pub fn code_verifier() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn oauth_url(
    m: &Marketplace,
    hosts: &Hosts,
    with_username: bool,
    serial: &str,
    verifier: &str,
) -> String {
    let (assoc_handle, page_id) = if with_username {
        (
            format!("amzn_audible_ios_lap_{}", m.country_code),
            "amzn_audible_ios_privatepool",
        )
    } else {
        (
            format!("amzn_audible_ios_{}", m.country_code),
            "amzn_audible_ios",
        )
    };
    let return_to = format!("{}/ap/maplanding", hosts.signin);
    let client = format!("device:{}", client_id(serial));
    let challenge = code_challenge(verifier);
    let params: [(&str, &str); 18] = [
        ("openid.oa2.response_type", "code"),
        ("openid.oa2.code_challenge_method", "S256"),
        ("openid.oa2.code_challenge", &challenge),
        ("openid.return_to", &return_to),
        ("openid.assoc_handle", &assoc_handle),
        (
            "openid.identity",
            "http://specs.openid.net/auth/2.0/identifier_select",
        ),
        ("pageId", page_id),
        ("accountStatusPolicy", "P1"),
        (
            "openid.claimed_id",
            "http://specs.openid.net/auth/2.0/identifier_select",
        ),
        ("openid.mode", "checkid_setup"),
        ("openid.ns.oa2", "http://www.amazon.com/ap/ext/oauth/2"),
        ("openid.oa2.client_id", &client),
        (
            "openid.ns.pape",
            "http://specs.openid.net/extensions/pape/1.0",
        ),
        ("marketPlaceId", m.marketplace_id),
        ("openid.oa2.scope", "device_auth_access"),
        ("forceMobileLayout", "true"),
        ("openid.ns", "http://specs.openid.net/auth/2.0"),
        ("openid.pape.max_auth_age", "0"),
    ];
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish();
    format!("{}/ap/signin?{query}", hosts.signin)
}

/// Reads the authorization code from the address the browser ended on.
/// That page usually shows an error or "page not found"; the address is what matters.
pub fn authorization_code(pasted: &str) -> Result<String, AudibleError> {
    let pasted = pasted.trim();
    let url = url::Url::parse(pasted).map_err(|_| {
        AudibleError::InvalidCallback("paste the whole address, starting with https://".into())
    })?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return Err(AudibleError::InvalidCallback("not a web address".into()));
    }
    url.query_pairs()
        .find(|(k, _)| k == CODE_PARAM)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            AudibleError::InvalidCallback(
                "it has no authorization code; finish signing in first".into(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audible::locale::marketplace;

    #[test]
    fn client_id_is_hex_of_serial_and_device_type() {
        assert_eq!(client_id("AB"), hex::encode("AB#A2CZJZGLK2JJVM"));
    }

    #[test]
    fn challenge_matches_rfc7636_example() {
        // RFC 7636 appendix B.
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_and_serial_shapes() {
        let v = code_verifier();
        assert_eq!(v.len(), 43);
        let s = device_serial();
        assert_eq!(s.len(), 40);
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn url_carries_marketplace_and_pkce() {
        let m = marketplace("us").unwrap();
        let hosts = Hosts::for_marketplace(m, false);
        let p = start(m, &hosts, false, 0).unwrap();
        let url = url::Url::parse(&p.url).unwrap();
        assert_eq!(url.host_str(), Some("www.amazon.com"));
        assert_eq!(url.path(), "/ap/signin");
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["marketPlaceId"], "AF2M0KC94RCEA");
        assert_eq!(q["openid.assoc_handle"], "amzn_audible_ios_us");
        assert_eq!(
            q["openid.oa2.code_challenge"],
            code_challenge(&p.code_verifier)
        );
        assert_eq!(
            q["openid.oa2.client_id"],
            format!("device:{}", client_id(&p.serial))
        );
        assert_eq!(
            q["openid.return_to"],
            "https://www.amazon.com/ap/maplanding"
        );
    }

    #[test]
    fn username_login_uses_audible_host_and_is_limited() {
        let us = marketplace("us").unwrap();
        let p = start(us, &Hosts::for_marketplace(us, true), true, 0).unwrap();
        assert!(p.url.starts_with("https://www.audible.com/ap/signin?"));
        assert!(p.url.contains("amzn_audible_ios_lap_us"));
        assert!(p.url.contains("amzn_audible_ios_privatepool"));

        let jp = marketplace("jp").unwrap();
        assert!(matches!(
            start(jp, &Hosts::for_marketplace(jp, true), true, 0),
            Err(AudibleError::UsernameLoginUnsupported)
        ));
    }

    #[test]
    fn reads_code_from_pasted_address() {
        let code = authorization_code(
            "  https://www.amazon.com/ap/maplanding?openid.assoc_handle=x&openid.oa2.authorization_code=ANcode123&openid.mode=id_res \n",
        )
        .unwrap();
        assert_eq!(code, "ANcode123");
        assert!(authorization_code("ANcode123").is_err());
        assert!(authorization_code("https://www.amazon.com/ap/maplanding?x=1").is_err());
        assert!(
            authorization_code("https://www.amazon.com/?openid.oa2.authorization_code=").is_err()
        );
    }
}

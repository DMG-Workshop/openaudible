//! Device registration, access-token refresh and deregistration.

use super::{
    error::snippet,
    locale::Hosts,
    login::{client_id, PendingLogin, DEVICE_TYPE},
    AudibleError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Device profile sent at registration and refresh (the iPhone app's).
pub const APP_NAME: &str = "Audible";
pub const APP_VERSION: &str = "4.60";
pub const OS_VERSION: &str = "26.2";
pub const SOFTWARE_VERSION: &str = "46000856";

/// Everything needed to call the API for one account. Stored only in the
/// OS credential store, never in the database.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    pub country_code: String,
    pub with_username: bool,
    pub device_serial: String,
    pub device_name: Option<String>,
    pub customer_id: Option<String>,
    pub customer_name: Option<String>,
    pub adp_token: String,
    pub device_private_key: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Unix milliseconds when `access_token` stops working.
    pub expires_ms: i64,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("country_code", &self.country_code)
            .field("customer_name", &self.customer_name)
            .field("device_name", &self.device_name)
            .finish_non_exhaustive()
    }
}

pub async fn register(
    http: &reqwest::Client,
    hosts: &Hosts,
    pending: &PendingLogin,
    authorization_code: &str,
    now_ms: i64,
) -> Result<Credentials, AudibleError> {
    let domain = cookie_domain(hosts);
    let body = json!({
        "requested_token_type": ["bearer", "mac_dms", "website_cookies", "store_authentication_cookie"],
        "cookies": {"website_cookies": [], "domain": domain},
        "registration_data": {
            "domain": "Device",
            "app_version": APP_VERSION,
            "device_serial": pending.serial,
            "device_type": DEVICE_TYPE,
            "device_name": "%FIRST_NAME%%FIRST_NAME_POSSESSIVE_STRING%%DUPE_STRATEGY_1ST%Audible for iPhone",
            "os_version": OS_VERSION,
            "software_version": SOFTWARE_VERSION,
            "device_model": "iPhone",
            "app_name": APP_NAME,
        },
        "auth_data": {
            "client_id": client_id(&pending.serial),
            "authorization_code": authorization_code,
            "code_verifier": pending.code_verifier,
            "code_algorithm": "SHA-256",
            "client_domain": "DeviceLegacy",
        },
        "requested_extensions": ["device_info", "customer_info"],
    });

    let resp = http
        .post(format!("{}/auth/register", hosts.auth_api))
        .json(&body)
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        return Err(AudibleError::RegistrationRejected(registration_error(
            &text,
        )));
    }
    parse_registration(&text, pending, now_ms)
}

fn cookie_domain(hosts: &Hosts) -> String {
    // ".amazon.com" from "https://api.amazon.com" (tests use a plain host; harmless).
    let host = hosts
        .auth_api
        .split("://")
        .nth(1)
        .unwrap_or(&hosts.auth_api);
    format!(".{}", host.strip_prefix("api.").unwrap_or(host))
}

fn registration_error(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let e = &v["response"]["error"];
            e["message"]
                .as_str()
                .or_else(|| e["code"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| snippet(body))
}

pub fn parse_registration(
    body: &str,
    pending: &PendingLogin,
    now_ms: i64,
) -> Result<Credentials, AudibleError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|_| AudibleError::Protocol("registration response is not JSON".into()))?;
    let ok = &v["response"]["success"];
    let tokens = &ok["tokens"];
    let s = |val: &Value, what: &str| -> Result<String, AudibleError> {
        val.as_str()
            .map(str::to_owned)
            .ok_or_else(|| AudibleError::Protocol(format!("registration response has no {what}")))
    };
    let expires_in = tokens["bearer"]["expires_in"]
        .as_i64()
        .or_else(|| tokens["bearer"]["expires_in"].as_str()?.parse().ok())
        .unwrap_or(3600);
    let ext = &ok["extensions"];
    let opt = |val: &Value| val.as_str().map(str::to_owned);
    Ok(Credentials {
        country_code: pending.country_code.clone(),
        with_username: pending.with_username,
        device_serial: opt(&ext["device_info"]["device_serial_number"])
            .unwrap_or_else(|| pending.serial.clone()),
        device_name: opt(&ext["device_info"]["device_name"]),
        customer_id: opt(&ext["customer_info"]["user_id"]),
        customer_name: opt(&ext["customer_info"]["name"]),
        adp_token: s(&tokens["mac_dms"]["adp_token"], "adp_token")?,
        device_private_key: s(&tokens["mac_dms"]["device_private_key"], "device key")?,
        access_token: s(&tokens["bearer"]["access_token"], "access token")?,
        refresh_token: s(&tokens["bearer"]["refresh_token"], "refresh token")?,
        expires_ms: now_ms + expires_in * 1000,
    })
}

/// Exchanges the refresh token for a new access token. Returns (token, expires_ms).
pub async fn refresh(
    http: &reqwest::Client,
    hosts: &Hosts,
    refresh_token: &str,
    now_ms: i64,
) -> Result<(String, i64), AudibleError> {
    let resp = http
        .post(format!("{}/auth/token", hosts.auth_api))
        .form(&[
            ("app_name", APP_NAME),
            ("app_version", APP_VERSION),
            ("source_token", refresh_token),
            ("requested_token_type", "access_token"),
            ("source_token_type", "refresh_token"),
        ])
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await?;
    if status.as_u16() == 400 || status.as_u16() == 401 || status.as_u16() == 403 {
        // invalid_grant and friends: the device was removed or the token revoked.
        return Err(AudibleError::Unauthorized);
    }
    if !status.is_success() {
        return Err(status_error(status.as_u16(), None, &text));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| AudibleError::Protocol("token response is not JSON".into()))?;
    let token = v["access_token"]
        .as_str()
        .ok_or_else(|| AudibleError::Protocol("token response has no access_token".into()))?;
    let expires_in = v["expires_in"].as_i64().unwrap_or(3600);
    Ok((token.to_owned(), now_ms + expires_in * 1000))
}

/// Removes this device from the Amazon account. Its tokens stop working.
pub async fn deregister(
    http: &reqwest::Client,
    hosts: &Hosts,
    access_token: &str,
) -> Result<(), AudibleError> {
    let resp = http
        .post(format!("{}/auth/deregister", hosts.auth_api))
        .header("x-amz-access-token", access_token)
        .json(&json!({"deregister_all_existing_accounts": false}))
        .send()
        .await?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    Err(status_error(status.as_u16(), None, &text))
}

/// Maps an HTTP failure status to an error.
pub fn status_error(
    status: u16,
    retry_after: Option<std::time::Duration>,
    body: &str,
) -> AudibleError {
    match status {
        400 => AudibleError::BadRequest(snippet(body)),
        401 | 403 => AudibleError::Unauthorized,
        404 => AudibleError::NotFound,
        429 => AudibleError::RateLimited { retry_after },
        500..=599 => AudibleError::Server(status),
        _ => AudibleError::Unexpected {
            status,
            body: snippet(body),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> PendingLogin {
        PendingLogin {
            country_code: "us".into(),
            with_username: false,
            serial: "SERIAL".into(),
            code_verifier: "VERIFIER".into(),
            url: String::new(),
            created_ms: 0,
        }
    }

    #[test]
    fn parses_registration_and_redacts_debug() {
        let body = r#"{"response":{"success":{
            "tokens":{"bearer":{"access_token":"AT","refresh_token":"RT","expires_in":"3600"},
                      "mac_dms":{"adp_token":"ADP","device_private_key":"KEY"}},
            "extensions":{"device_info":{"device_name":"Pat's Audible for iPhone","device_serial_number":"SERIAL"},
                          "customer_info":{"user_id":"amzn1.account.X","name":"Pat"}}}}}"#;
        let c = parse_registration(body, &pending(), 1_000).unwrap();
        assert_eq!(c.access_token, "AT");
        assert_eq!(c.expires_ms, 1_000 + 3_600_000);
        assert_eq!(c.customer_name.as_deref(), Some("Pat"));
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("AT\"") && !dbg.contains("KEY") && !dbg.contains("RT"));
    }

    #[test]
    fn missing_tokens_is_a_protocol_error() {
        assert!(matches!(
            parse_registration(r#"{"response":{"success":{}}}"#, &pending(), 0),
            Err(AudibleError::Protocol(_))
        ));
    }

    #[test]
    fn cookie_domain_from_host() {
        let h = Hosts::for_marketplace(crate::audible::locale::marketplace("uk").unwrap(), false);
        assert_eq!(cookie_domain(&h), ".amazon.co.uk");
    }
}

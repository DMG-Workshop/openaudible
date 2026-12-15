//! Authenticated calls to the Audible catalog API.
//!
//! Requests are signed with the device key when it is usable (no expiry, no
//! refresh). Otherwise the access token is sent and refreshed when expired,
//! once, under a lock, so concurrent callers share one refresh.

use super::{
    device::{self, Credentials},
    locale::Hosts,
    sign::{signing_date, Signer},
    AudibleError,
};
use crate::db::now_ms;
use serde_json::Value;
use std::time::Duration;
use tokio::sync::Mutex;

pub const API_VERSION: &str = "1.0";
/// Refresh a little before the server's expiry.
const EXPIRY_MARGIN_MS: i64 = 60_000;

pub struct AudibleClient {
    http: reqwest::Client,
    hosts: Hosts,
    creds: Mutex<Credentials>,
    signer: Option<Signer>,
}

impl AudibleClient {
    pub fn new(http: reqwest::Client, hosts: Hosts, creds: Credentials) -> Self {
        let signer = Signer::new(&creds.device_private_key, &creds.adp_token)
            .map_err(|e| tracing::warn!("request signing unavailable, using bearer token: {e}"))
            .ok();
        Self {
            http,
            hosts,
            creds: Mutex::new(creds),
            signer,
        }
    }

    /// Current credentials, including any refreshed access token, for saving.
    pub async fn credentials(&self) -> Credentials {
        self.creds.lock().await.clone()
    }

    /// `GET /1.0/{path}?{query}` and parse the JSON body.
    pub async fn get_json(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, AudibleError> {
        let mut url = url::Url::parse(&format!(
            "{}/{API_VERSION}/{}",
            self.hosts.audible_api,
            path.trim_start_matches('/')
        ))
        .map_err(|e| AudibleError::Protocol(format!("bad API URL: {e}")))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let path_and_query = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };

        let mut req = self.http.get(url).header("Accept", "application/json");
        if let Some(signer) = &self.signer {
            let date = signing_date(time::OffsetDateTime::now_utc());
            for (k, v) in signer.headers("GET", &path_and_query, b"", &date) {
                req = req.header(k, v);
            }
        } else {
            req = req.header("x-amz-access-token", self.access_token().await?);
        }

        let resp = req.send().await?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let text = resp.text().await?;
        if !(200..300).contains(&status) {
            return Err(device::status_error(status, retry_after, &text));
        }
        serde_json::from_str(&text)
            .map_err(|_| AudibleError::Protocol(format!("{path} did not return JSON")))
    }

    async fn access_token(&self) -> Result<String, AudibleError> {
        let mut creds = self.creds.lock().await;
        if creds.expires_ms - EXPIRY_MARGIN_MS <= now_ms() {
            let (token, expires) =
                device::refresh(&self.http, &self.hosts, &creds.refresh_token, now_ms()).await?;
            creds.access_token = token;
            creds.expires_ms = expires;
        }
        Ok(creds.access_token.clone())
    }
}

//! Account lifecycle used by the app:
//!
//! ```text
//! (none) --start_login--> pending --finish_login(pasted URL)--> registered
//! registered --sync--> registered            (catalog saved in one transaction)
//! registered --401 / refresh refused--> needs_reauth --start/finish_login--> new account row
//! any --remove_account--> (device deregistered best-effort, secrets and rows deleted)
//! ```

use super::{
    accounts::{self, secret_key, Account, CatalogItem, CatalogQuery, SecretStore, SyncReport},
    client::AudibleClient,
    covers,
    device::{self, Credentials},
    library::{self, FetchOptions},
    locale::{self, Hosts, Marketplace, MARKETPLACES},
    login::{self, PendingLogin, LOGIN_TTL_MS},
    AudibleError,
};
use crate::{
    db::{now_ms, with_db, Db},
    AppError,
};
use futures_util::{stream, StreamExt};
use parking_lot::Mutex;
use rand::RngCore;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub type HostsFn = Arc<dyn Fn(&Marketplace, bool) -> Hosts + Send + Sync>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginStart {
    pub login_id: String,
    pub url: String,
}

pub struct AudibleService {
    db: Db,
    http: reqwest::Client,
    secrets: Arc<dyn SecretStore>,
    hosts: HostsFn,
    fetch: FetchOptions,
    pending: Mutex<HashMap<String, PendingLogin>>,
    syncing: Mutex<HashMap<i64, CancellationToken>>,
    cover_dir: Option<PathBuf>,
    cover_hosts: Vec<String>,
    covering: Mutex<HashSet<i64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverReport {
    pub saved: usize,
    pub failed: usize,
}

impl AudibleService {
    pub fn new(db: Db, secrets: Arc<dyn SecretStore>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("AudioShelf/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("HTTP client");
        Self {
            db,
            http,
            secrets,
            hosts: Arc::new(Hosts::for_marketplace),
            fetch: FetchOptions::default(),
            pending: Mutex::default(),
            syncing: Mutex::default(),
            cover_dir: None,
            cover_hosts: covers::DEFAULT_COVER_HOSTS
                .iter()
                .map(|h| (*h).to_owned())
                .collect(),
            covering: Mutex::default(),
        }
    }

    /// Points every request at other hosts (tests use a mock server).
    pub fn with_hosts(mut self, hosts: HostsFn) -> Self {
        self.hosts = hosts;
        self
    }

    /// Enables cover caching into `dir` (inside the app data folder).
    pub fn with_cover_dir(mut self, dir: PathBuf) -> Self {
        self.cover_dir = Some(dir);
        self
    }

    /// Replaces the allowed cover image hosts (tests use the mock server).
    pub fn with_cover_hosts(mut self, hosts: Vec<String>) -> Self {
        self.cover_hosts = hosts;
        self
    }

    pub fn with_fetch_options(mut self, fetch: FetchOptions) -> Self {
        self.fetch = fetch;
        self
    }

    pub fn marketplaces(&self) -> &'static [Marketplace] {
        MARKETPLACES
    }

    fn hosts_for(&self, country_code: &str, with_username: bool) -> Result<Hosts, AudibleError> {
        Ok((self.hosts)(
            locale::marketplace(country_code)?,
            with_username,
        ))
    }

    /// Returns the URL to open in the user's browser.
    pub fn start_login(
        &self,
        country_code: &str,
        with_username: bool,
    ) -> Result<LoginStart, AudibleError> {
        let m = locale::marketplace(country_code)?;
        let now = now_ms();
        let pending = login::start(m, &(self.hosts)(m, with_username), with_username, now)?;
        let mut id = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut id);
        let login_id = hex::encode(id);
        let url = pending.url.clone();
        let mut map = self.pending.lock();
        map.retain(|_, p| now - p.created_ms < LOGIN_TTL_MS);
        map.insert(login_id.clone(), pending);
        Ok(LoginStart { login_id, url })
    }

    pub fn cancel_login(&self, login_id: &str) {
        self.pending.lock().remove(login_id);
    }

    /// Takes the address the browser ended on, registers the device and saves the account.
    pub async fn finish_login(
        &self,
        login_id: &str,
        pasted_url: &str,
    ) -> Result<Account, AppError> {
        // Validate before consuming the pending login, so a bad paste can be retried.
        let code = login::authorization_code(pasted_url)?;
        let pending = self
            .pending
            .lock()
            .remove(login_id)
            .ok_or(AudibleError::UnknownLogin)?;
        if now_ms() - pending.created_ms >= LOGIN_TTL_MS {
            return Err(AudibleError::LoginExpired.into());
        }
        let hosts = self.hosts_for(&pending.country_code, pending.with_username)?;
        let creds = device::register(&self.http, &hosts, &pending, &code, now_ms()).await?;

        let row_creds = creds.clone();
        let id = with_db(&self.db, move |c| {
            accounts::insert_account(c, &row_creds, now_ms())
        })
        .await?;
        if let Err(e) = self.save_secret(id, &creds).await {
            // No secret means an unusable row; undo it.
            with_db(&self.db, move |c| accounts::delete_account(c, id)).await?;
            return Err(e.into());
        }
        self.account(id).await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>, AppError> {
        with_db(&self.db, |c| accounts::list_accounts(c)).await
    }

    async fn account(&self, id: i64) -> Result<Account, AppError> {
        with_db(&self.db, move |c| accounts::get_account(c, id))
            .await?
            .ok_or_else(|| AppError::Internal(format!("no Audible account {id}")))
    }

    async fn load_secret(&self, id: i64) -> Result<Option<Credentials>, AudibleError> {
        let store = self.secrets.clone();
        let raw = tokio::task::spawn_blocking(move || store.get(&secret_key(id)))
            .await
            .map_err(|e| AudibleError::SecretStore(e.to_string()))??;
        raw.map(|s| {
            serde_json::from_str(&s)
                .map_err(|_| AudibleError::SecretStore("saved sign-in is unreadable".into()))
        })
        .transpose()
    }

    async fn save_secret(&self, id: i64, creds: &Credentials) -> Result<(), AudibleError> {
        let store = self.secrets.clone();
        let json =
            serde_json::to_string(creds).map_err(|e| AudibleError::SecretStore(e.to_string()))?;
        tokio::task::spawn_blocking(move || store.set(&secret_key(id), &json))
            .await
            .map_err(|e| AudibleError::SecretStore(e.to_string()))?
    }

    /// Downloads the whole library list and saves it. One sync per account at a time.
    pub async fn sync(&self, account_id: i64) -> Result<SyncReport, AppError> {
        let cancel = CancellationToken::new();
        {
            let mut running = self.syncing.lock();
            if running.contains_key(&account_id) {
                return Err(AppError::Internal("this account is already syncing".into()));
            }
            running.insert(account_id, cancel.clone());
        }
        let result = self.sync_inner(account_id, &cancel).await;
        self.syncing.lock().remove(&account_id);
        result
    }

    pub fn cancel_sync(&self, account_id: i64) {
        if let Some(t) = self.syncing.lock().get(&account_id) {
            t.cancel();
        }
    }

    async fn sync_inner(
        &self,
        account_id: i64,
        cancel: &CancellationToken,
    ) -> Result<SyncReport, AppError> {
        let Some(creds) = self.load_secret(account_id).await? else {
            self.mark_needs_reauth(account_id, "saved sign-in is missing")
                .await?;
            return Err(AudibleError::Unauthorized.into());
        };
        let hosts = self.hosts_for(&creds.country_code, creds.with_username)?;
        let run_id = with_db(&self.db, move |c| {
            accounts::start_run(c, account_id, now_ms())
        })
        .await?;
        let client = AudibleClient::new(self.http.clone(), hosts, creds.clone());

        let fetched = library::fetch_all(&client, &self.fetch, cancel).await;

        let latest = client.credentials().await;
        if latest != creds {
            if let Err(e) = self.save_secret(account_id, &latest).await {
                tracing::warn!("could not save refreshed token: {e}");
            }
        }

        match fetched {
            Ok((items, stats)) => {
                let mut report = with_db(&self.db, move |c| {
                    accounts::save_sync(c, account_id, run_id, &items, stats.pages, now_ms())
                })
                .await?;
                report.retries = stats.retries;
                Ok(report)
            }
            Err(e) => {
                let msg = e.to_string();
                with_db(&self.db, move |c| {
                    accounts::fail_run(c, run_id, account_id, &msg, now_ms())
                })
                .await?;
                if matches!(e, AudibleError::Unauthorized) {
                    self.mark_needs_reauth(account_id, &e.to_string()).await?;
                }
                Err(e.into())
            }
        }
    }

    async fn mark_needs_reauth(&self, id: i64, why: &str) -> Result<(), AppError> {
        let why = why.to_owned();
        with_db(&self.db, move |c| {
            accounts::set_state(c, id, "needs_reauth", Some(&why))
        })
        .await
    }

    pub async fn items(&self, q: CatalogQuery) -> Result<Vec<CatalogItem>, AppError> {
        with_db(&self.db, move |c| accounts::search_items(c, &q)).await
    }

    /// Removes the account. With `deregister`, first asks Amazon to remove the
    /// device; a failure there is returned only if `force` is false.
    pub async fn remove_account(
        &self,
        id: i64,
        deregister: bool,
        force: bool,
    ) -> Result<(), AppError> {
        self.cancel_sync(id);
        if deregister {
            if let Some(creds) = self.load_secret(id).await? {
                let hosts = self.hosts_for(&creds.country_code, creds.with_username)?;
                let token = if creds.expires_ms > now_ms() {
                    Ok(creds.access_token.clone())
                } else {
                    device::refresh(&self.http, &hosts, &creds.refresh_token, now_ms())
                        .await
                        .map(|(t, _)| t)
                };
                let result = match token {
                    Ok(t) => device::deregister(&self.http, &hosts, &t).await,
                    Err(e) => Err(e),
                };
                match result {
                    Ok(()) | Err(AudibleError::Unauthorized) => {}
                    Err(e) if !force => return Err(e.into()),
                    Err(e) => tracing::warn!("device deregistration failed, removing anyway: {e}"),
                }
            }
        }
        let store = self.secrets.clone();
        tokio::task::spawn_blocking(move || store.delete(&secret_key(id))).await??;
        if let Some(dir) = &self.cover_dir {
            remove_account_covers(dir, id).await;
        }
        with_db(&self.db, move |c| accounts::delete_account(c, id)).await
    }
}

impl AudibleService {
    /// Store page for a catalog item, for "Open in Audible".
    pub async fn item_url(&self, account_id: i64, asin: String) -> Result<String, AppError> {
        if asin.is_empty() || asin.len() > 20 || !asin.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(AppError::Internal("invalid ASIN".into()));
        }
        let acct = self.account(account_id).await?;
        let m = locale::marketplace(&acct.country_code)?;
        Ok(format!("https://www.audible.{}/pd/{asin}", m.domain))
    }
}

impl AudibleService {
    /// Saves local copies of covers that are missing or whose URL changed.
    /// Failures are counted and logged; a later run retries them.
    pub async fn cache_covers(&self, account_id: i64) -> Result<CoverReport, AppError> {
        let Some(dir) = self.cover_dir.clone() else {
            return Ok(CoverReport::default());
        };
        if !self.covering.lock().insert(account_id) {
            return Err(AppError::Internal(
                "covers are already being saved for this account".into(),
            ));
        }
        let result = self.cache_covers_inner(account_id, dir).await;
        self.covering.lock().remove(&account_id);
        result
    }

    async fn cache_covers_inner(
        &self,
        account_id: i64,
        dir: PathBuf,
    ) -> Result<CoverReport, AppError> {
        let pending = with_db(&self.db, move |c| accounts::pending_covers(c, account_id)).await?;
        let results: Vec<_> = stream::iter(pending)
            .map(|p| {
                let dir = dir.clone();
                async move {
                    if !covers::safe_asin(&p.asin) {
                        return (p, Err(AudibleError::Protocol("unusable ASIN".into())));
                    }
                    let stem = format!("{account_id}-{}", p.asin);
                    let r = covers::fetch(&self.http, &p.url, &self.cover_hosts, &dir, &stem).await;
                    (p, r)
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

        let mut report = CoverReport::default();
        let mut saved = Vec::new();
        for (p, r) in results {
            match r {
                Ok(path) => saved.push((p, path.to_string_lossy().into_owned())),
                Err(e) => {
                    report.failed += 1;
                    tracing::warn!("cover for {}: {e}", p.asin);
                }
            }
        }
        report.saved = saved.len();
        with_db(&self.db, move |c| {
            let tx = c.transaction()?;
            for (p, path) in &saved {
                accounts::set_cover(&tx, account_id, &p.asin, path, &p.url)?;
            }
            tx.commit()
        })
        .await?;
        Ok(report)
    }
}

/// Deletes `{id}-*` files from the cover folder. Best-effort.
async fn remove_account_covers(dir: &std::path::Path, account_id: i64) {
    let prefix = format!("{account_id}-");
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            if let Err(e) = tokio::fs::remove_file(entry.path()).await {
                tracing::warn!("could not delete cover {}: {e}", entry.path().display());
            }
        }
    }
}

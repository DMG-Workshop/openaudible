//! Tauri shell: wires audioshelf-core into commands and window events.
//! No business logic lives here; each command delegates to the core crate.

use audioshelf_core::{
    audible::{
        accounts::{Account, CatalogItem, CatalogQuery, SecretStore, SyncReport},
        locale::Marketplace,
        service::{CoverReport, LoginStart},
        AudibleError, AudibleService,
    },
    db::{self, with_db, Db},
    jobs::{ConvertOpts, EventSink, JobEvent, JobManager},
    library::{self, BookDetail, BookSummary},
    scan::{self, ScanReport},
    AppError,
};
use std::{path::PathBuf, sync::Arc};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

pub const JOB_EVENT: &str = "job://progress";

pub struct AppState {
    pub db: Db,
    pub ffprobe: PathBuf,
    pub jobs: JobManager,
    pub audible: Arc<AudibleService>,
}

/// Audible tokens and device keys in the OS credential store
/// (macOS Keychain, Windows Credential Manager, Secret Service on Linux).
struct KeyringStore {
    service: String,
}

impl KeyringStore {
    fn entry(&self, key: &str) -> Result<keyring::Entry, AudibleError> {
        keyring::Entry::new(&self.service, key)
            .map_err(|e| AudibleError::SecretStore(e.to_string()))
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>, AudibleError> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(AudibleError::SecretStore(e.to_string())),
        }
    }
    fn set(&self, key: &str, value: &str) -> Result<(), AudibleError> {
        self.entry(key)?
            .set_password(value)
            .map_err(|e| AudibleError::SecretStore(e.to_string()))
    }
    fn delete(&self, key: &str) -> Result<(), AudibleError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AudibleError::SecretStore(e.to_string())),
        }
    }
}

/// Forwards core job events to the WebView.
struct TauriSink(AppHandle);

impl EventSink for TauriSink {
    fn job_event(&self, event: JobEvent) {
        let _ = self.0.emit(JOB_EVENT, event);
    }
}

/// Prefers the sidecar next to the app binary (where Tauri places `externalBin`);
/// falls back to PATH for `tauri dev`.
pub fn bundled_binary(name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(&file)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(file))
}

#[tauri::command]
async fn scan_library(
    state: State<'_, AppState>,
    roots: Vec<PathBuf>,
) -> Result<ScanReport, AppError> {
    scan::scan(&state.db, &state.ffprobe, roots).await
}

#[tauri::command]
async fn search_books(
    state: State<'_, AppState>,
    query: String,
    offset: i64,
    limit: i64,
) -> Result<Vec<BookSummary>, AppError> {
    with_db(&state.db, move |c| {
        library::search(c, &query, offset, limit)
    })
    .await
}

#[tauri::command]
async fn get_book(state: State<'_, AppState>, id: i64) -> Result<Option<BookDetail>, AppError> {
    with_db(&state.db, move |c| library::detail(c, id)).await
}

#[tauri::command]
async fn enqueue_convert(
    state: State<'_, AppState>,
    book_ids: Vec<i64>,
    opts: ConvertOpts,
) -> Result<Vec<i64>, AppError> {
    state.jobs.enqueue(book_ids, opts).await
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: i64) -> Result<(), AppError> {
    state.jobs.cancel(job_id)
}

#[tauri::command]
fn audible_marketplaces(state: State<'_, AppState>) -> Vec<Marketplace> {
    state.audible.marketplaces().to_vec()
}

/// Starts a sign-in and opens Amazon's page in the system browser. The URL is
/// returned too, so the user can open it by hand if the browser did not start.
#[tauri::command]
fn audible_start_login(
    app: AppHandle,
    state: State<'_, AppState>,
    country_code: String,
    with_username: bool,
) -> Result<LoginStart, AppError> {
    let start = state.audible.start_login(&country_code, with_username)?;
    if app.opener().open_url(&start.url, None::<&str>).is_err() {
        // The error text contains the sign-in URL; keep it out of logs.
        tracing::warn!("could not open the system browser for sign-in");
    }
    Ok(start)
}

#[tauri::command]
fn audible_cancel_login(state: State<'_, AppState>, login_id: String) {
    state.audible.cancel_login(&login_id);
}

#[tauri::command]
async fn audible_finish_login(
    state: State<'_, AppState>,
    login_id: String,
    url: String,
) -> Result<Account, AppError> {
    state.audible.finish_login(&login_id, &url).await
}

#[tauri::command]
async fn audible_accounts(state: State<'_, AppState>) -> Result<Vec<Account>, AppError> {
    state.audible.accounts().await
}

#[tauri::command]
async fn audible_sync(state: State<'_, AppState>, account_id: i64) -> Result<SyncReport, AppError> {
    state.audible.sync(account_id).await
}

#[tauri::command]
async fn audible_cache_covers(
    state: State<'_, AppState>,
    account_id: i64,
) -> Result<CoverReport, AppError> {
    state.audible.cache_covers(account_id).await
}

#[tauri::command]
fn audible_cancel_sync(state: State<'_, AppState>, account_id: i64) {
    state.audible.cancel_sync(account_id);
}

#[tauri::command]
async fn audible_items(
    state: State<'_, AppState>,
    query: CatalogQuery,
) -> Result<Vec<CatalogItem>, AppError> {
    state.audible.items(query).await
}

#[tauri::command]
async fn audible_remove_account(
    state: State<'_, AppState>,
    account_id: i64,
    deregister: bool,
    force: bool,
) -> Result<(), AppError> {
    state
        .audible
        .remove_account(account_id, deregister, force)
        .await
}

#[tauri::command]
async fn audible_open_item(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    asin: String,
) -> Result<(), AppError> {
    let url = state.audible.item_url(account_id, asin).await?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| AppError::Internal(format!("could not open the browser: {e}")))
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data)?;
            let db = db::open(&data.join("library.sqlite"))?;
            let jobs = JobManager::new(
                db.clone(),
                Arc::new(TauriSink(app.handle().clone())),
                bundled_binary("ffmpeg"),
                data.join("scratch"),
                2,
            );
            let audible = Arc::new(
                AudibleService::new(
                    db.clone(),
                    Arc::new(KeyringStore {
                        service: app.config().identifier.clone(),
                    }),
                )
                .with_cover_dir(data.join("audible-covers")),
            );
            app.manage(AppState {
                audible,
                db,
                ffprobe: bundled_binary("ffprobe"),
                jobs,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            scan_library,
            search_books,
            get_book,
            enqueue_convert,
            cancel_job,
            audible_marketplaces,
            audible_start_login,
            audible_cancel_login,
            audible_finish_login,
            audible_accounts,
            audible_sync,
            audible_cancel_sync,
            audible_cache_covers,
            audible_items,
            audible_remove_account,
            audible_open_item,
        ])
        .run(tauri::generate_context!())
        .expect("error while running AudioShelf");
}

//! Audible sign-in and catalog sync against a mock HTTP server.
//! Response bodies are hand-written to the shapes the client expects; they are
//! not captured from Amazon.

use audioshelf_core::{
    audible::{
        accounts::{secret_key, CatalogQuery, MemoryStore, SecretStore},
        device::Credentials,
        library::FetchOptions,
        locale::Hosts,
        AudibleError, AudibleService,
    },
    db, AppError,
};
use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use wiremock::{
    matchers::{
        body_partial_json, body_string_contains, header, header_exists, method, path, query_param,
    },
    Mock, MockServer, ResponseTemplate,
};

struct Env {
    db: db::Db,
    server: MockServer,
    store: Arc<MemoryStore>,
    svc: Arc<AudibleService>,
    covers: tempfile::TempDir,
}

async fn env(page_size: u32, backoff: Duration) -> Env {
    let server = MockServer::start().await;
    let store = Arc::new(MemoryStore::default());
    let uri = server.uri();
    let db = db::open_in_memory().unwrap();
    let covers = tempfile::tempdir().unwrap();
    let svc = AudibleService::new(db.clone(), store.clone())
        .with_hosts(Arc::new(move |_, _| Hosts::all(&uri)))
        .with_cover_dir(covers.path().join("covers"))
        .with_cover_hosts(vec!["127.0.0.1".into()])
        .with_fetch_options(FetchOptions {
            page_size,
            max_retries: 3,
            base_backoff: backoff,
            max_backoff: backoff * 8,
            max_pages: 10,
        });
    Env {
        db,
        server,
        store,
        svc: Arc::new(svc),
        covers,
    }
}

fn rsa_pem() -> String {
    let key = rsa::RsaPrivateKey::new(&mut rand::thread_rng(), 1024).unwrap();
    key.to_pkcs1_pem(LineEnding::LF).unwrap().to_string()
}

fn registration(private_key: &str) -> Value {
    json!({"response": {"success": {
        "tokens": {
            "bearer": {"access_token": "AT-1", "refresh_token": "RT-1", "expires_in": "3600"},
            "mac_dms": {"adp_token": "ADP-1", "device_private_key": private_key},
            "website_cookies": [], "store_authentication_cookie": {"cookie": "x"}
        },
        "extensions": {
            "device_info": {"device_name": "Pat's Audible for iPhone", "device_serial_number": "S"},
            "customer_info": {"user_id": "amzn1.account.TEST", "name": "Pat"}
        }
    }}})
}

fn item(asin: &str, title: &str) -> Value {
    json!({"asin": asin, "title": title, "authors": [{"name": "Some Author"}],
           "series": [{"title": "Saga", "sequence": "1"}], "runtime_length_min": 60,
           "purchase_date": "2024-01-01T00:00:00Z",
           "product_images": {"500": format!("https://img.example/{asin}.jpg")}})
}

fn callback(code: &str) -> String {
    format!("https://www.amazon.com/ap/maplanding?openid.assoc_handle=amzn_audible_ios_us&openid.oa2.authorization_code={code}")
}

async fn signed_in(e: &Env, private_key: &str) -> i64 {
    Mock::given(method("POST"))
        .and(path("/auth/register"))
        .and(body_partial_json(
            json!({"auth_data": {"authorization_code": "CODE", "code_algorithm": "SHA-256"}}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(registration(private_key)))
        .expect(1)
        .named("register")
        .mount(&e.server)
        .await;
    let start = e.svc.start_login("us", false).unwrap();
    assert!(start.url.contains("/ap/signin?"));
    e.svc
        .finish_login(&start.login_id, &callback("CODE"))
        .await
        .unwrap()
        .id
}

fn q(account: i64, query: impl Into<String>, include_removed: bool) -> CatalogQuery {
    CatalogQuery {
        account_id: Some(account),
        query: query.into(),
        include_removed,
        limit: 50,
        ..Default::default()
    }
}

fn creds(e: &Env, id: i64) -> Credentials {
    serde_json::from_str(&e.store.get(&secret_key(id)).unwrap().unwrap()).unwrap()
}

#[tokio::test]
async fn sign_in_then_paged_signed_sync_and_removal_tracking() {
    let e = env(2, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;

    let acct = &e.svc.accounts().await.unwrap()[0];
    assert_eq!(acct.display_name.as_deref(), Some("Pat"));
    assert_eq!(acct.state, "registered");
    assert_eq!(creds(&e, id).access_token, "AT-1");

    let page = |n: &str| {
        Mock::given(method("GET"))
            .and(path("/1.0/library"))
            .and(query_param("page", n))
            .and(query_param("num_results", "2"))
            .and(header("x-adp-token", "ADP-1"))
            .and(header("x-adp-alg", "SHA256withRSA:1.0"))
            .and(header_exists("x-adp-signature"))
    };
    page("1")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"items": [item("A1", "One"), item("A2", "Two")]})),
        )
        .up_to_n_times(1)
        .mount(&e.server)
        .await;
    page("2")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items": [item("A3", "Three")]})),
        )
        .up_to_n_times(1)
        .mount(&e.server)
        .await;

    let r = e.svc.sync(id).await.unwrap();
    assert_eq!((r.pages, r.items, r.added, r.removed), (2, 3, 3, 0));

    let found = e.svc.items(q(id, "saga", false)).await.unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].authors, "Some Author");
    assert_eq!(
        found[0]
            .cover_url
            .as_deref()
            .map(|u| u.starts_with("https://img.example/")),
        Some(true)
    );

    // Second sync: A2 is gone (returned), the others remain.
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .and(query_param("page", "1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items": [item("A1", "One")]})),
        )
        .mount(&e.server)
        .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let r = e.svc.sync(id).await.unwrap();
    assert_eq!((r.items, r.added, r.removed), (1, 0, 2));
    assert_eq!(
        e.svc
            .items(q(id, String::new(), false))
            .await
            .unwrap()
            .len(),
        1
    );
    let all = e.svc.items(q(id, String::new(), true)).await.unwrap();
    assert_eq!(all.iter().filter(|i| i.removed).count(), 2);
    assert_eq!(e.svc.accounts().await.unwrap()[0].item_count, 1);
}

#[tokio::test]
async fn bad_paste_can_be_retried_and_rejection_creates_no_account() {
    let e = env(1000, Duration::from_millis(1)).await;
    Mock::given(method("POST"))
        .and(path("/auth/register"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({"response": {"error": {"code": "InvalidValue", "message": "authorization code expired"}}}),
        ))
        .mount(&e.server)
        .await;
    let start = e.svc.start_login("us", false).unwrap();

    let err = e
        .svc
        .finish_login(&start.login_id, "https://www.amazon.com/ap/maplanding")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        AppError::Audible(AudibleError::InvalidCallback(_))
    ));

    let err = e
        .svc
        .finish_login(&start.login_id, &callback("OLD"))
        .await
        .unwrap_err();
    match err {
        AppError::Audible(AudibleError::RegistrationRejected(m)) => assert!(m.contains("expired")),
        other => panic!("unexpected {other:?}"),
    }
    assert!(e.svc.accounts().await.unwrap().is_empty());
    // The code is single-use, so the pending login is gone.
    assert!(matches!(
        e.svc
            .finish_login(&start.login_id, &callback("OLD"))
            .await
            .unwrap_err(),
        AppError::Audible(AudibleError::UnknownLogin)
    ));
}

#[tokio::test]
async fn username_login_is_refused_outside_us_uk_de() {
    let e = env(1000, Duration::from_millis(1)).await;
    assert!(e.svc.start_login("us", true).is_ok());
    assert!(matches!(
        e.svc.start_login("jp", true),
        Err(AudibleError::UsernameLoginUnsupported)
    ));
}

#[tokio::test]
async fn rate_limit_and_server_errors_are_retried() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&e.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&e.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"items": [item("A1", "One")]})),
        )
        .mount(&e.server)
        .await;
    let r = e.svc.sync(id).await.unwrap();
    assert_eq!((r.items, r.retries), (1, 2));
}

#[tokio::test]
async fn persistent_server_errors_give_up_and_record_the_failure() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(500))
        .expect(4) // first try + 3 retries
        .mount(&e.server)
        .await;
    let err = e.svc.sync(id).await.unwrap_err();
    assert!(matches!(err, AppError::Audible(AudibleError::Server(500))));
    let a = &e.svc.accounts().await.unwrap()[0];
    assert_eq!(a.state, "registered");
    assert!(a.last_error.as_deref().unwrap().contains("500"));
}

#[tokio::test]
async fn unauthorized_marks_account_for_sign_in_again() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"message\":\"no\"}"))
        .expect(1)
        .mount(&e.server)
        .await;
    let err = e.svc.sync(id).await.unwrap_err();
    assert!(matches!(err, AppError::Audible(AudibleError::Unauthorized)));
    assert_eq!(e.svc.accounts().await.unwrap()[0].state, "needs_reauth");
}

#[tokio::test]
async fn bearer_fallback_refreshes_expired_token_and_saves_it() {
    let e = env(1000, Duration::from_millis(1)).await;
    // An unusable device key forces the bearer path.
    let id = signed_in(&e, "not a key").await;
    let mut c = creds(&e, id);
    c.expires_ms = 0;
    e.store
        .set(&secret_key(id), &serde_json::to_string(&c).unwrap())
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/auth/token"))
        .and(body_string_contains("source_token=RT-1"))
        .and(body_string_contains("source_token_type=refresh_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": "AT-2", "expires_in": 3600})),
        )
        .expect(1)
        .mount(&e.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .and(header("x-amz-access-token", "AT-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": []})))
        .expect(1)
        .mount(&e.server)
        .await;
    e.svc.sync(id).await.unwrap();
    assert_eq!(creds(&e, id).access_token, "AT-2");
}

#[tokio::test]
async fn refused_refresh_needs_sign_in_again() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, "not a key").await;
    let mut c = creds(&e, id);
    c.expires_ms = 0;
    e.store
        .set(&secret_key(id), &serde_json::to_string(&c).unwrap())
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/auth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_string("{\"error\":\"invalid_grant\"}"))
        .mount(&e.server)
        .await;
    assert!(e.svc.sync(id).await.is_err());
    assert_eq!(e.svc.accounts().await.unwrap()[0].state, "needs_reauth");
}

#[tokio::test]
async fn cancel_stops_a_sync_waiting_to_retry() {
    let e = env(1000, Duration::from_secs(30)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&e.server)
        .await;
    let svc = e.svc.clone();
    let task = tokio::spawn(async move { svc.sync(id).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        matches!(e.svc.sync(id).await, Err(AppError::Internal(_))),
        "second sync must be refused"
    );
    e.svc.cancel_sync(id);
    let res = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        res,
        Err(AppError::Audible(AudibleError::Cancelled))
    ));
}

#[tokio::test]
async fn remove_account_deregisters_and_deletes_secrets() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("POST"))
        .and(path("/auth/deregister"))
        .and(header("x-amz-access-token", "AT-1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"response": {"success": {}}})),
        )
        .expect(1)
        .mount(&e.server)
        .await;
    e.svc.remove_account(id, true, false).await.unwrap();
    assert!(e.svc.accounts().await.unwrap().is_empty());
    assert!(e.store.get(&secret_key(id)).unwrap().is_none());
}

#[tokio::test]
async fn failed_deregistration_keeps_account_unless_forced() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    Mock::given(method("POST"))
        .and(path("/auth/deregister"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&e.server)
        .await;
    assert!(e.svc.remove_account(id, true, false).await.is_err());
    assert_eq!(e.svc.accounts().await.unwrap().len(), 1);
    e.svc.remove_account(id, true, true).await.unwrap();
    assert!(e.svc.accounts().await.unwrap().is_empty());
}

#[tokio::test]
async fn catalog_items_link_to_matching_local_books() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    {
        let c = e.db.lock();
        let add = |key: &str, title: &str, author: &str, missing: i64| {
            c.execute(
                "INSERT INTO books (group_key, title, author, missing, added_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, 0)",
                rusqlite::params![key, title, author, missing],
            )
            .unwrap();
            c.last_insert_rowid()
        };
        // Written without keys, as by a scan before this feature: backfill fills them.
        let dune = add("/books/dune", "Dune (Unabridged)", "Herbert, Frank", 0);
        add("/books/other-dune", "Dune", "Someone Else", 0);
        add("/books/gone", "Hyperion", "Dan Simmons", 1);
        audioshelf_core::matching::backfill(&c).unwrap();
        assert_eq!(dune, 1);
    }
    let mut hyperion = item("A2", "Hyperion");
    hyperion["authors"] = json!([{"name": "Dan Simmons"}]);
    let mut dune = item("A1", "Dune");
    dune["authors"] = json!([{"name": "Frank Herbert"}]);
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"items": [dune, hyperion, item("A3", "Not On Disk")]})),
        )
        .mount(&e.server)
        .await;
    e.svc.sync(id).await.unwrap();

    let items = e.svc.items(q(id, String::new(), false)).await.unwrap();
    let local = |asin: &str| items.iter().find(|i| i.asin == asin).unwrap().local_book_id;
    assert_eq!(
        local("A1"),
        Some(1),
        "same title and surname, different tag formats"
    );
    assert_eq!(local("A2"), None, "local copy is missing from disk");
    assert_eq!(local("A3"), None);

    let mut only = q(id, "", false);
    only.not_on_disk = true;
    let missing: Vec<_> = e
        .svc
        .items(only)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.asin)
        .collect();
    assert_eq!(missing.len(), 2);
    assert!(!missing.contains(&"A1".to_owned()));
}

#[tokio::test]
async fn asin_match_wins_and_claims_its_book() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    {
        let c = e.db.lock();
        let add = |key: &str, title: &str, asin: &str| {
            c.execute(
                "INSERT INTO books (group_key, title, author, asin, missing, added_at, updated_at)
                 VALUES (?1, ?2, 'Frank Herbert', ?3, 0, 0, 0)",
                rusqlite::params![key, title, asin],
            )
            .unwrap();
            c.last_insert_rowid()
        };
        // Tagged with the full-cast edition's ASIN, but titled like the plain one.
        assert_eq!(add("/books/dune-cast", "Dune", "B0CASTCAST"), 1);
        // A renamed file whose title no longer matches anything.
        assert_eq!(add("/books/x", "Track 01", "B0MESSIAH1"), 2);
        // An ASIN from another store's edition does not block a title match.
        assert_eq!(add("/books/hyperion", "Hyperion", "B0UKSTORE1"), 3);
        audioshelf_core::matching::backfill(&c).unwrap();
    }
    let with_author = |asin: &str, title: &str| {
        let mut v = item(asin, title);
        v["authors"] = json!([{"name": "Frank Herbert"}]);
        v
    };
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [
            with_author("B0PLAINPL1", "Dune"),
            with_author("B0CASTCAST", "Dune: Full Cast Edition"),
            with_author("B0MESSIAH1", "Dune Messiah"),
            with_author("B0HYPERIO1", "Hyperion"),
        ]})))
        .mount(&e.server)
        .await;
    e.svc.sync(id).await.unwrap();

    let items = e.svc.items(q(id, "", false)).await.unwrap();
    let get = |asin: &str| {
        let i = items.iter().find(|i| i.asin == asin).unwrap();
        (i.local_book_id, i.match_kind.clone())
    };
    assert_eq!(get("B0CASTCAST"), (Some(1), Some("asin".into())));
    assert_eq!(get("B0MESSIAH1"), (Some(2), Some("asin".into())));
    assert_eq!(
        get("B0PLAINPL1"),
        (None, None),
        "the only Dune on disk is the full-cast edition"
    );
    assert_eq!(get("B0HYPERIO1"), (Some(3), Some("title".into())));
}

#[tokio::test]
async fn covers_are_cached_safely_and_only_once() {
    let e = env(1000, Duration::from_millis(1)).await;
    let id = signed_in(&e, &rsa_pem()).await;
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F'];
    Mock::given(method("GET"))
        .and(path("/img/A1.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(jpeg.to_vec()))
        .expect(1)
        .mount(&e.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/img/A2.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>sign in</html>"))
        .mount(&e.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/img/A1-new.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(jpeg.to_vec()))
        .expect(1)
        .mount(&e.server)
        .await;

    let with_cover = |asin: &str, url: String| {
        let mut i = item(asin, asin);
        i["product_images"] = json!({"500": url});
        i
    };
    let base = e.server.uri();
    let library = |a1: &str| {
        json!({"items": [
            with_cover("A1", format!("{base}/img/{a1}")),
            with_cover("A2", format!("{base}/img/A2.jpg")),
            with_cover("A3", "https://not-allowed.example/x.jpg".into()),
        ]})
    };
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(200).set_body_json(library("A1.jpg")))
        .up_to_n_times(1)
        .mount(&e.server)
        .await;
    e.svc.sync(id).await.unwrap();

    let r = e.svc.cache_covers(id).await.unwrap();
    assert_eq!(
        (r.saved, r.failed),
        (1, 2),
        "HTML body and foreign host are refused"
    );
    let items = e.svc.items(q(id, "", false)).await.unwrap();
    let a1 = items.iter().find(|i| i.asin == "A1").unwrap();
    let saved = a1.cover_path.clone().expect("A1 cover cached");
    assert!(saved.starts_with(e.covers.path().to_str().unwrap()));
    assert!(saved.ends_with(&format!("{id}-A1.jpg")));
    assert_eq!(std::fs::read(&saved).unwrap(), jpeg);
    assert!(items
        .iter()
        .filter(|i| i.asin != "A1")
        .all(|i| i.cover_path.is_none()));
    let leftovers: Vec<_> = std::fs::read_dir(e.covers.path().join("covers"))
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(leftovers, vec![format!("{id}-A1.jpg")], "no partial files");

    // Second run: A1 is not fetched again (expect(1) above); the refused ones retry.
    let r = e.svc.cache_covers(id).await.unwrap();
    assert_eq!((r.saved, r.failed), (0, 2));

    // The cover URL changes on the next sync: it is fetched again.
    Mock::given(method("GET"))
        .and(path("/1.0/library"))
        .respond_with(ResponseTemplate::new(200).set_body_json(library("A1-new.jpg")))
        .mount(&e.server)
        .await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    e.svc.sync(id).await.unwrap();
    let r = e.svc.cache_covers(id).await.unwrap();
    assert_eq!((r.saved, r.failed), (1, 2));

    // Removing the account deletes its covers.
    e.svc.remove_account(id, false, false).await.unwrap();
    assert_eq!(
        std::fs::read_dir(e.covers.path().join("covers"))
            .unwrap()
            .count(),
        0
    );
}

# Audible library sync: protocol notes and architecture (Steps 1 and 2)

Status: implemented as catalog sync in `crates/audioshelf-core/src/audible/`.
Decisions made in review: Rust inside AudioShelf; system browser with the
final address pasted back; Audible-username sign-in supported (US, UK, DE);
the risk of undocumented endpoints and iPhone device type accepted.
Local-file linking is done with stored match keys (`src/matching.rs`, migrations
0003 and 0005: ASIN from tags or names first, then title/author) instead of a
`book_links` table. Cover caching is done (`src/audible/covers.rs`,
migration 0004). Companion PDFs and incremental sync were investigated and
dropped; see "Dropped after review" below.

Scope: sign in, register a device, persist and refresh tokens, sync the library
catalog, and fetch cover art. **Out of scope:**
license or voucher requests, activation bytes, and anything that decrypts AAX/AAXC
audio. Audio stays in Audible's own apps; the catalog links out to them.

Source read: `audible` 0.13.1 (mkb79/Audible, AGPL-3.0-only), sdist from PyPI.
File:line references below point into `src/audible/`. Do not copy code from it
into this repo unless the repo also adopts AGPL; reimplement from these notes.
Evidence tags: **[read]** = seen in that source; **[unverified]** = from its
public docs or general knowledge, not checked in this session.

## 1. Protocol

### 1.1 Marketplaces [read: localization.py:10-67]

| country_code | domain | marketplace id |
|---|---|---|
| us | com | AF2M0KC94RCEA |
| uk | co.uk | A2I9A3Q2GNFNGQ |
| de | de | AN7V1F1VY261K |
| fr | fr | A2728XDNODOQ8T |
| ca | ca | A2CQZ5RBY40XE |
| it | it | A2N7FU2W2BU2ZC |
| au | com.au | AN7EY7DTAW63G |
| in | in | AJO3FBRUE6J4S |
| jp | co.jp | A1QAP3MOU4173J |
| es | es | ALMIKO4SZCSAR |
| br | com.br | A10J1VAYUDTYRN |

The domain drives every host: `www.amazon.{domain}` (login),
`api.amazon.{domain}` (register, token), `api.audible.{domain}` (data API).
API base is `https://api.audible.{domain}/1.0/` [read: client.py:86-102].
Switching marketplace swaps only the API host; tokens are tied to the
registration domain [read: client.py:134-136].

### 1.2 Login: OAuth2 + PKCE via Amazon's OpenID page [read: login.py:236-311, 600-661]

1. `serial` = 40 random alphanumerics. `client_id` = hex(serial + `#A2CZJZGLK2JJVM`).
2. `code_verifier` = base64url(32 random bytes), no padding; challenge = S256.
3. Open `https://www.amazon.{domain}/ap/signin?...` with `openid.oa2.response_type=code`,
   `openid.oa2.code_challenge(_method)`, `openid.oa2.client_id=device:{client_id}`,
   `openid.oa2.scope=device_auth_access`, `openid.return_to=https://www.amazon.{domain}/ap/maplanding`,
   `openid.assoc_handle=amzn_audible_ios_{cc}`, `pageId=amzn_audible_ios`, `marketPlaceId`.
4. The user completes the login in a real browser (password, 2FA, CAPTCHA,
   approval push: all handled by Amazon's page). The final redirect to
   `/ap/maplanding` carries `openid.oa2.authorization_code` in its query.
5. The app captures that URL (embedded WebView navigation hook, or the user
   pastes it) and extracts the code.

Recommendation: **external/WebView login only.** The library also has a
scripted login that scrapes the HTML form and detects CAPTCHA/MFA/CVF/approval
pages (login.py:335-370, 560-598). It breaks often and handles the password
in-app; skip it. With a browser login, 2FA and CAPTCHA are Amazon's problem and
our states just become "waiting for browser" and "timed out / cancelled".

### 1.3 Device registration [read: register.py:11-108]

`POST https://api.amazon.{domain}/auth/register` (JSON) with:
- `auth_data`: client_id, authorization_code, code_verifier, `code_algorithm: SHA-256`, `client_domain: DeviceLegacy`
- `registration_data`: device_serial, device_type `A2CZJZGLK2JJVM`, app/os/software versions, model
- `requested_token_type`: bearer, mac_dms, website_cookies, store_authentication_cookie
- `requested_extensions`: device_info, customer_info

Response `response.success`: `tokens.bearer.{access_token, refresh_token, expires_in}`,
`tokens.mac_dms.{adp_token, device_private_key}`, `website_cookies[]`,
`extensions.{device_info, customer_info}`. Non-200 -> error body.

This registers a "device" on the user's Amazon account (visible under
Manage Your Content and Devices). Provide **deregister**:
`POST https://api.amazon.{domain}/auth/deregister` [read: register.py:110-153].

### 1.4 Request authentication [read: auth.py:224-272, 615-760]

Two modes, signing preferred:
- **Signing:** headers `x-adp-token`, `x-adp-alg: SHA256withRSA:1.0`,
  `x-adp-signature: base64(RSA-SHA256(key, "{METHOD}\n{path+query}\n{date}\n{body}\n{adp_token}")):{date}`,
  date = UTC ISO-8601 + `Z`. The key never expires, so no refresh is needed.
- **Bearer:** `Authorization: Bearer {access_token}` (plus client-id header, helper not read).

### 1.5 Token refresh [read: auth.py:43-121, 883-942]

`POST https://api.amazon.{domain}/auth/token` (form) with `app_name=Audible`,
`app_version`, `source_token={refresh_token}`, `source_token_type=refresh_token`,
`requested_token_type=access_token`. Response: `access_token`, `expires_in`
(docstring: 60 minutes). Refresh is lazy (only when expired) and guarded by a
lock with a re-check inside it so concurrent requests refresh once. Copy that pattern.

### 1.6 Persistence [read: auth.py:316, 424-475, 762-850]

Persisted: locale, serial (in device_info), adp_token, device_private_key,
access_token, refresh_token, expires, website_cookies, customer_info.
The library optionally password-encrypts the file. Ours: store secrets in the
OS keychain (Keychain / Credential Manager / Secret Service), with only
non-secret metadata (marketplace, account display name, device name) in SQLite.

### 1.7 Errors [read: client.py:55-72, exceptions.py]

400 BadRequest; 401/403 Unauthorized; 404 NotFound; 429 RateLimit;
503 ServerError; others Unexpected; timeouts NotResponding; connection
failures NetworkError. No retry/backoff in the library itself: we add it.

### 1.8 Library endpoints [unverified: library docs, not in the package code]

- `GET /1.0/library?num_results=1000&page=N&response_groups=...&sort_by=-PurchaseDate`
  Page until a page returns fewer than `num_results` items.
- Useful `response_groups`: `product_desc, product_attrs, contributors, series,
  media, relationships, product_extended_attrs, pdf_url, origin_asin, is_finished, percent_complete`.
- `GET /1.0/library/{asin}?response_groups=...` for a single item.
- Incremental sync: `purchased_after` (RFC 3339) filters by purchase date. See "Dropped after review".
- Cover art: `product_images` in the `media` group gives public image URLs (no auth).

All shapes in 1.8 must be confirmed with one real, logged-in request before we
write models against them. I'll capture a redacted fixture for tests then.

## 2. Data model and state machine

### 2.1 Account state machine

```
Unauthenticated
  --start_login(marketplace)--> AwaitingBrowser{serial, verifier, oauth_url, started_at}
AwaitingBrowser
  --callback(url with authorization_code)--> Registering
  --cancel | timeout(10 min)--> Unauthenticated
  --callback without code--> LoginFailed{reason}
Registering
  --200--> Registered{tokens}
  --4xx--> LoginFailed{server message}     (code is single-use: restart login)
  --network--> Registering (retry x3 with backoff, then LoginFailed)
Registered
  --request with expired bearer--> Refreshing --ok--> Registered
                                              --401/invalid_grant--> NeedsReauth
  --401 on signed request--> NeedsReauth   (device removed from Amazon side)
  --deregister--> Unauthenticated (tokens wiped)
NeedsReauth --start_login--> AwaitingBrowser
```

### 2.2 Sync state machine (per account)

```
Idle --sync()--> Fetching{page} --page ok--> Fetching{page+1}
Fetching --last page--> Reconciling --> Idle{last_sync_at}
Fetching --429--> Backoff{retry_after or 2^n s, max 5 min} --> Fetching{same page}
Fetching --401--> (account -> NeedsReauth), Idle{error}
Fetching --5xx/network--> Backoff (max 5 tries) --> Idle{error}
any --cancel--> Idle (nothing committed: pages staged, reconcile is one transaction)
```

Reconcile: upsert by (account_id, asin); items not seen this sync are marked
`removed_at` (returned/refunded), never deleted.

### 2.3 Extras queue (replaces download/convert)

Jobs: `cover(asin, url)` (companion PDFs dropped, see below). States
Queued -> Running -> Done | Failed{retryable} | Cancelled, same as the
existing AudioShelf JobManager. Audio: the UI shows "Open in Audible" and,
if a DRM-free local file is matched (title/author/ASIN tag), links the two.

### 2.4 Tables (SQLite, migration 0002)

```
accounts(id, marketplace, display_name, customer_id, device_serial,
         device_name, state, created_at, last_sync_at, last_error)
  -- secrets live in the OS keychain under key "audioshelf/account/{id}"
audible_items(account_id, asin, title, subtitle, authors_json, narrators_json,
              series_json, runtime_min, release_date, purchase_date,
              language, cover_url, pdf_url, is_finished, percent_complete,
              raw_json, synced_at, removed_at,
              PRIMARY KEY(account_id, asin))
book_links(book_id -> books.id, account_id, asin, match_kind)   -- local file <-> catalog
sync_runs(id, account_id, started_at, finished_at, pages, items, error)
```

`raw_json` keeps the full item so new fields need no re-sync.

## Open questions for review

1. Language: Rust inside the existing AudioShelf core (my default, it fits the
   repo), or a separate Python/C#/TS tool?
2. Login capture: embedded Tauri WebView watching for `/ap/maplanding`, or
   system browser plus paste-the-URL? (WebView is smoother; paste is simpler.)
3. Is the `www.audible.*` "username login" variant needed? It's only offered for
   de/com/co.uk [read: login.py:270-276].
4. OK to accept the risk that this uses undocumented endpoints and impersonates
   the iOS app's device type, which may conflict with Audible's terms?

## Dropped after review

Checked against AudibleApi (the C# library Libation uses), commit at
`github.com/rmcrackan/AudibleApi` HEAD on 2026-12-15:

- **Companion PDFs.** `GetPdfDownloadLinkAsync` (`AudibleApi/Api.Download.cs:407`)
  reads `pdf_url` from the content **license** response (`Api.Download.cs:139-174`).
  License requests are out of scope for this project, so PDFs are not fetched.
  The catalog keeps `pdf_url IS NOT NULL` as a "has PDF" flag only.
- **Incremental sync.** `/1.0/library` accepts `purchased_after`
  (`Api.Library.cs:196`), but Libation itself always passes 1970-01-01, i.e. a
  full sync (`Api.Library.cs:278`, `:400`). A date-filtered sync would miss
  removals and progress changes (`is_finished`, `percent_complete`) on older
  books, and AudioShelf already requests 1,000 items per page, so a full sync of
  a few thousand books is a handful of requests. Full sync stays the only mode.


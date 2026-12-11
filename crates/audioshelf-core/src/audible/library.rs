//! Library catalog: item model, lenient parsing, and paged fetch with retry.
//!
//! The response shape is not documented by Amazon. Parsing takes only `asin`
//! as required and keeps the raw item, so new or renamed fields need no re-sync.

use super::{client::AudibleClient, AudibleError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const RESPONSE_GROUPS: &str = "product_desc,product_attrs,contributors,series,media,\
relationships,product_extended_attrs,pdf_url,is_finished,percent_complete";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesRef {
    pub title: String,
    pub sequence: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryItem {
    pub asin: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub authors: Vec<String>,
    pub narrators: Vec<String>,
    pub series: Vec<SeriesRef>,
    pub runtime_min: Option<i64>,
    pub release_date: Option<String>,
    pub purchase_date: Option<String>,
    pub language: Option<String>,
    pub cover_url: Option<String>,
    pub pdf_url: Option<String>,
    pub is_finished: Option<bool>,
    pub percent_complete: Option<f64>,
    pub raw: Value,
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|p| text(&p["name"])).collect())
        .unwrap_or_default()
}

/// Picks the largest image from `product_images` (`{"500": url, "1215": url}`).
fn cover(v: &Value) -> Option<String> {
    v.as_object()?
        .iter()
        .filter_map(|(size, url)| Some((size.parse::<u32>().unwrap_or(0), text(url)?)))
        .max_by_key(|(size, _)| *size)
        .map(|(_, url)| url)
}

pub fn parse_item(v: &Value) -> Result<LibraryItem, AudibleError> {
    let asin = text(&v["asin"])
        .ok_or_else(|| AudibleError::Protocol("library item has no asin".into()))?;
    Ok(LibraryItem {
        title: text(&v["title"]).unwrap_or_else(|| asin.clone()),
        asin,
        subtitle: text(&v["subtitle"]),
        authors: names(&v["authors"]),
        narrators: names(&v["narrators"]),
        series: v["series"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        Some(SeriesRef {
                            title: text(&s["title"])?,
                            sequence: text(&s["sequence"]),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        runtime_min: v["runtime_length_min"].as_i64(),
        release_date: text(&v["release_date"]),
        purchase_date: text(&v["purchase_date"]),
        language: text(&v["language"]),
        cover_url: cover(&v["product_images"]),
        pdf_url: text(&v["pdf_url"]),
        is_finished: v["is_finished"].as_bool(),
        percent_complete: v["percent_complete"].as_f64(),
        raw: v.clone(),
    })
}

/// Items in one page. A malformed item is skipped (and logged), not fatal.
pub fn parse_page(v: &Value) -> Result<Vec<LibraryItem>, AudibleError> {
    let items = v["items"]
        .as_array()
        .ok_or_else(|| AudibleError::Protocol("library response has no items list".into()))?;
    Ok(items
        .iter()
        .filter_map(|i| {
            parse_item(i)
                .map_err(|e| tracing::warn!("skipping library item: {e}"))
                .ok()
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub page_size: u32,
    /// Retries per page for rate limits, server errors and network errors.
    pub max_retries: u32,
    pub base_backoff: Duration,
    pub max_backoff: Duration,
    /// Safety stop for a server that never returns a short page.
    pub max_pages: u32,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            page_size: 1000,
            max_retries: 5,
            base_backoff: Duration::from_secs(2),
            max_backoff: Duration::from_secs(300),
            max_pages: 200,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchStats {
    pub pages: u32,
    pub retries: u32,
}

/// Fetches every page of the library. Stops at the first page shorter than
/// `page_size`. Nothing is written here; the caller saves all items at once.
pub async fn fetch_all(
    client: &AudibleClient,
    opts: &FetchOptions,
    cancel: &CancellationToken,
) -> Result<(Vec<LibraryItem>, FetchStats), AudibleError> {
    let mut items = Vec::new();
    let mut stats = FetchStats::default();
    let page_size = opts.page_size.to_string();
    for page in 1..=opts.max_pages {
        let page_str = page.to_string();
        let query = [
            ("num_results", page_size.as_str()),
            ("page", page_str.as_str()),
            ("response_groups", RESPONSE_GROUPS),
            ("sort_by", "-PurchaseDate"),
        ];
        let mut attempt = 0;
        let body = loop {
            if cancel.is_cancelled() {
                return Err(AudibleError::Cancelled);
            }
            match client.get_json("library", &query).await {
                Ok(v) => break v,
                Err(e) if e.is_retryable() && attempt < opts.max_retries => {
                    let wait = match &e {
                        AudibleError::RateLimited {
                            retry_after: Some(d),
                        } => *d,
                        _ => opts.base_backoff.saturating_mul(1 << attempt.min(16)),
                    }
                    .min(opts.max_backoff);
                    tracing::info!("library page {page}: {e}; retrying in {wait:?}");
                    attempt += 1;
                    stats.retries += 1;
                    tokio::select! {
                        () = cancel.cancelled() => return Err(AudibleError::Cancelled),
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                Err(e) => return Err(e),
            }
        };
        stats.pages = page;
        let raw_count = body["items"].as_array().map_or(0, Vec::len);
        items.extend(parse_page(&body)?);
        if raw_count < opts.page_size as usize {
            return Ok((items, stats));
        }
    }
    Err(AudibleError::Protocol(format!(
        "library has more than {} pages; stopping",
        opts.max_pages
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_item_leniently() {
        let v = json!({
            "asin": "B0TEST0001", "title": "The Book", "subtitle": "",
            "authors": [{"name": "A. Writer", "asin": "x"}, {"name": " "}],
            "narrators": [{"name": "N. Reader"}],
            "series": [{"title": "Saga", "sequence": "2"}, {"sequence": "3"}],
            "runtime_length_min": 615, "release_date": "2020-01-01",
            "purchase_date": "2021-05-05T10:00:00Z", "language": "english",
            "product_images": {"500": "https://img/500.jpg", "1215": "https://img/1215.jpg"},
            "is_finished": true, "percent_complete": 100.0, "new_field": 1
        });
        let i = parse_item(&v).unwrap();
        assert_eq!(i.subtitle, None);
        assert_eq!(i.authors, vec!["A. Writer"]);
        assert_eq!(
            i.series,
            vec![SeriesRef {
                title: "Saga".into(),
                sequence: Some("2".into())
            }]
        );
        assert_eq!(i.cover_url.as_deref(), Some("https://img/1215.jpg"));
        assert_eq!(i.runtime_min, Some(615));
        assert_eq!(i.raw["new_field"], 1);
    }

    #[test]
    fn item_without_asin_is_skipped_and_title_falls_back() {
        let page = json!({"items": [{"title": "no asin"}, {"asin": "B1"}]});
        let items = parse_page(&page).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "B1");
        assert!(parse_page(&json!({})).is_err());
    }
}

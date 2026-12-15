//! Audible account sign-in and library catalog sync.
//!
//! Scope: register this app as a device on the user's Amazon account, keep its
//! tokens, and read the library catalog (titles, authors, series, cover URLs).
//! This module never requests content licenses or activation bytes and never
//! decrypts audio. Protocol notes and sources: `docs/audible-sync-design.md`.
//!
//! These endpoints are undocumented by Amazon and can change without notice.

pub mod accounts;
pub mod client;
pub mod covers;
pub mod device;
pub mod error;
pub mod library;
pub mod locale;
pub mod login;
pub mod service;
pub mod sign;

pub use error::AudibleError;
pub use service::AudibleService;

use super::AudibleError;
use serde::Serialize;

/// One Audible store. Values from the `audible` Python package's locale table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marketplace {
    pub country_code: &'static str,
    pub name: &'static str,
    pub domain: &'static str,
    pub marketplace_id: &'static str,
}

impl Marketplace {
    /// Sign-in with an Audible (not Amazon) username exists only for these stores.
    pub fn supports_username_login(&self) -> bool {
        matches!(self.domain, "com" | "co.uk" | "de")
    }
}

pub const MARKETPLACES: &[Marketplace] = &[
    mp("us", "United States", "com", "AF2M0KC94RCEA"),
    mp("uk", "United Kingdom", "co.uk", "A2I9A3Q2GNFNGQ"),
    mp("de", "Germany", "de", "AN7V1F1VY261K"),
    mp("fr", "France", "fr", "A2728XDNODOQ8T"),
    mp("ca", "Canada", "ca", "A2CQZ5RBY40XE"),
    mp("it", "Italy", "it", "A2N7FU2W2BU2ZC"),
    mp("au", "Australia", "com.au", "AN7EY7DTAW63G"),
    mp("in", "India", "in", "AJO3FBRUE6J4S"),
    mp("jp", "Japan", "co.jp", "A1QAP3MOU4173J"),
    mp("es", "Spain", "es", "ALMIKO4SZCSAR"),
    mp("br", "Brazil", "com.br", "A10J1VAYUDTYRN"),
];

const fn mp(
    country_code: &'static str,
    name: &'static str,
    domain: &'static str,
    marketplace_id: &'static str,
) -> Marketplace {
    Marketplace {
        country_code,
        name,
        domain,
        marketplace_id,
    }
}

pub fn marketplace(country_code: &str) -> Result<&'static Marketplace, AudibleError> {
    MARKETPLACES
        .iter()
        .find(|m| m.country_code.eq_ignore_ascii_case(country_code))
        .ok_or_else(|| AudibleError::UnknownMarketplace(country_code.to_owned()))
}

/// Base URLs (scheme + host, no trailing slash) for one account. Tests point
/// all three at a mock server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    /// Browser sign-in page host.
    pub signin: String,
    /// Device registration and token host.
    pub auth_api: String,
    /// Catalog API host.
    pub audible_api: String,
}

impl Hosts {
    pub fn for_marketplace(m: &Marketplace, with_username: bool) -> Self {
        let brand = if with_username { "audible" } else { "amazon" };
        Self {
            signin: format!("https://www.{brand}.{}", m.domain),
            auth_api: format!("https://api.{brand}.{}", m.domain),
            audible_api: format!("https://api.audible.{}", m.domain),
        }
    }

    pub fn all(base: &str) -> Self {
        let base = base.trim_end_matches('/').to_owned();
        Self {
            signin: base.clone(),
            auth_api: base.clone(),
            audible_api: base,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_and_hosts() {
        let uk = marketplace("UK").unwrap();
        assert_eq!(uk.domain, "co.uk");
        assert!(uk.supports_username_login());
        assert!(!marketplace("jp").unwrap().supports_username_login());
        assert!(marketplace("zz").is_err());

        let us = marketplace("us").unwrap();
        let h = Hosts::for_marketplace(us, false);
        assert_eq!(h.signin, "https://www.amazon.com");
        assert_eq!(h.auth_api, "https://api.amazon.com");
        assert_eq!(h.audible_api, "https://api.audible.com");
        let h = Hosts::for_marketplace(us, true);
        assert_eq!(h.signin, "https://www.audible.com");
        assert_eq!(h.auth_api, "https://api.audible.com");
    }
}

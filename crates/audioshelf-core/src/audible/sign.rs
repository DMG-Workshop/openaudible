//! Request signing with the device key issued at registration
//! (`x-adp-*` headers, RSA PKCS#1 v1.5 over SHA-256).

use super::AudibleError;
use base64::{engine::general_purpose::STANDARD, Engine};
use rsa::{
    pkcs1::DecodeRsaPrivateKey,
    pkcs1v15::SigningKey,
    pkcs8::DecodePrivateKey,
    signature::{SignatureEncoding, Signer as _},
    RsaPrivateKey,
};
use sha2::Sha256;
use time::{macros::format_description, OffsetDateTime};

pub struct Signer {
    key: SigningKey<Sha256>,
    adp_token: String,
}

impl Signer {
    pub fn new(private_key_pem: &str, adp_token: &str) -> Result<Self, AudibleError> {
        let key = RsaPrivateKey::from_pkcs1_pem(private_key_pem)
            .or_else(|_| RsaPrivateKey::from_pkcs8_pem(private_key_pem))
            .map_err(|_| AudibleError::Protocol("device key is not a valid RSA key".into()))?;
        Ok(Self {
            key: SigningKey::new(key),
            adp_token: adp_token.to_owned(),
        })
    }

    /// Headers for one request. `path_and_query` is exactly what goes on the
    /// request line, e.g. `/1.0/library?page=1`.
    pub fn headers(
        &self,
        method: &str,
        path_and_query: &str,
        body: &[u8],
        date: &str,
    ) -> [(&'static str, String); 3] {
        let msg = message(method, path_and_query, date, body, &self.adp_token);
        let sig = self.key.sign(&msg).to_bytes();
        [
            ("x-adp-token", self.adp_token.clone()),
            ("x-adp-alg", "SHA256withRSA:1.0".to_owned()),
            (
                "x-adp-signature",
                format!("{}:{date}", STANDARD.encode(sig)),
            ),
        ]
    }
}

/// The signed string: method, path+query, date, body and token, newline-separated.
pub fn message(method: &str, path_and_query: &str, date: &str, body: &[u8], adp: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(path_and_query.len() + body.len() + adp.len() + 64);
    for part in [
        method.as_bytes(),
        path_and_query.as_bytes(),
        date.as_bytes(),
        body,
    ] {
        m.extend_from_slice(part);
        m.push(b'\n');
    }
    m.extend_from_slice(adp.as_bytes());
    m
}

/// Timestamp in the form the reference client sends
/// (`2026-01-02T03:04:05.123456+00:00Z`, Python's `isoformat()` plus `Z`).
pub fn signing_date(now: OffsetDateTime) -> String {
    let fmt = format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]+00:00Z"
    );
    now.to_offset(time::UtcOffset::UTC)
        .format(&fmt)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::{
        pkcs1::{EncodeRsaPrivateKey, LineEnding},
        pkcs1v15::{Signature, VerifyingKey},
        signature::Verifier,
    };

    #[test]
    fn message_layout() {
        let m = message("GET", "/1.0/library?page=1", "D", b"", "TOK");
        assert_eq!(m, b"GET\n/1.0/library?page=1\nD\n\nTOK");
    }

    #[test]
    fn date_format() {
        let t = time::macros::datetime!(2026-01-02 03:04:05.123456 UTC);
        assert_eq!(signing_date(t), "2026-01-02T03:04:05.123456+00:00Z");
    }

    #[test]
    fn signature_verifies_with_public_key() {
        let key = RsaPrivateKey::new(&mut rand::thread_rng(), 1024).unwrap();
        let pem = key.to_pkcs1_pem(LineEnding::LF).unwrap();
        let signer = Signer::new(&pem, "TOK").unwrap();
        let h = signer.headers("GET", "/1.0/library", b"", "D");
        assert_eq!(h[0], ("x-adp-token", "TOK".to_owned()));
        let (b64, date) = h[2].1.rsplit_once(':').unwrap();
        assert_eq!(date, "D");
        let sig = Signature::try_from(STANDARD.decode(b64).unwrap().as_slice()).unwrap();
        VerifyingKey::<Sha256>::new(key.to_public_key())
            .verify(&message("GET", "/1.0/library", "D", b"", "TOK"), &sig)
            .unwrap();
        assert!(Signer::new("not a key", "TOK").is_err());
    }
}

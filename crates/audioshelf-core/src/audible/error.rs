use std::time::Duration;

/// Errors from sign-in, registration and catalog requests. Messages are shown
/// to the user, so they never include tokens or full response bodies.
#[derive(Debug, thiserror::Error)]
pub enum AudibleError {
    #[error("unknown marketplace: {0}")]
    UnknownMarketplace(String),
    #[error("Audible username sign-in is only offered for the US, UK and Germany")]
    UsernameLoginUnsupported,
    #[error("no sign-in in progress with that id; start again")]
    UnknownLogin,
    #[error("this sign-in has expired; start again")]
    LoginExpired,
    #[error("that is not the address Amazon shows after sign-in: {0}")]
    InvalidCallback(String),
    #[error("Amazon refused the device registration: {0}")]
    RegistrationRejected(String),
    #[error("Audible no longer accepts this sign-in; sign in again")]
    Unauthorized,
    #[error("Audible is limiting requests; try again later")]
    RateLimited { retry_after: Option<Duration> },
    #[error("Audible rejected the request: {0}")]
    BadRequest(String),
    #[error("not found")]
    NotFound,
    #[error("Audible server error ({0})")]
    Server(u16),
    #[error("unexpected response from Audible ({status}): {body}")]
    Unexpected { status: u16, body: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected response shape: {0}")]
    Protocol(String),
    #[error("credential store: {0}")]
    SecretStore(String),
    #[error("cancelled")]
    Cancelled,
}

impl AudibleError {
    /// Worth retrying the same request after a pause.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Server(_) | Self::Network(_)
        )
    }
}

impl From<reqwest::Error> for AudibleError {
    fn from(e: reqwest::Error) -> Self {
        // reqwest errors can carry the URL; drop it (query strings are harmless
        // here, but keep messages short and uniform).
        Self::Network(e.without_url().to_string())
    }
}

/// Shortens a response body for error messages.
pub(crate) fn snippet(body: &str) -> String {
    const MAX: usize = 300;
    let body = body.trim();
    if body.len() <= MAX {
        return body.to_owned();
    }
    let mut end = MAX;
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &body[..end])
}

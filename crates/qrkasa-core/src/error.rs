use thiserror::Error as ThisError;

/// Errors of the core crate.
///
/// `Display` texts are English (for logs). The UI should translate using [`Error::code`].
#[derive(Debug, ThisError)]
pub enum Error {
    #[error("invalid certificate file: {0}")]
    Certificate(String),
    #[error("wrong certificate password")]
    WrongPassword,
    #[error("invalid value of `{field}`: {reason}")]
    InvalidValue { field: &'static str, reason: String },
    #[error("signing failed: {0}")]
    Signing(String),
    #[error("cannot parse response: {0}")]
    Response(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("bank API error ({bank}): {message}")]
    Bank { bank: &'static str, message: String },
    #[error("bank API rate limit, retry in {0} s")]
    BankRateLimited(u64),
}

impl Error {
    /// Stable identifier for UI localisation (e.g. `cert.wrong_password`).
    pub fn code(&self) -> &'static str {
        match self {
            Error::Certificate(_) => "cert.invalid",
            Error::WrongPassword => "cert.wrong_password",
            Error::InvalidValue { .. } => "input.invalid",
            Error::Signing(_) => "eet.signing",
            Error::Response(_) => "eet.bad_response",
            Error::Network(_) => "net.error",
            Error::Bank { .. } => "bank.error",
            Error::BankRateLimited(_) => "bank.rate_limited",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(field: &'static str, reason: impl Into<String>) -> Error {
    Error::InvalidValue { field, reason: reason.into() }
}

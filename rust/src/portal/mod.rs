mod client;
mod cookies;
mod credentials;
mod doh;
mod fetch_policy;
mod login_html;
mod php_cache;
mod recorder;
mod reviewer;
mod session;
mod url_guard;

pub use client::{LoginResult, PortalClient, PortalConnection};
pub use credentials::{Credentials, unwrap_php_serialized_string};
pub use fetch_policy::PortalFetchPolicy;
pub use recorder::{PortalResponseRecorder, RecordingContext};
pub(crate) use reviewer::matches_username as is_reviewer_username;
pub use session::{KeepAliveOutcome, PortalSession, PortalSessionManager};
pub use url_guard::PortalUrlGuard;

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalError {
    InvalidUrl,
    InvalidConfiguration,
    InvalidResponse,
    Connection,
    CredentialsRefused,
    LoginUnconfirmed,
    SessionExpired,
    InvalidCredentialsPayload,
    SessionStorage,
}

impl fmt::Display for PortalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidUrl => "URL is outside the allowed campus portal",
            Self::InvalidConfiguration => "Invalid campus portal configuration",
            Self::InvalidResponse => "Unexpected response from the campus portal",
            Self::Connection => "Campus portal request failed",
            Self::CredentialsRefused => "Campus portal refused the credentials",
            Self::LoginUnconfirmed => "Campus portal did not confirm the login",
            Self::SessionExpired => "Campus portal session expired",
            Self::InvalidCredentialsPayload => "Invalid stored campus credentials",
            Self::SessionStorage => "Campus portal session storage failed",
        })
    }
}

impl std::error::Error for PortalError {}

#[cfg(test)]
mod tests;

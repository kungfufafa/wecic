use crate::config::portal::PortalReviewerConfig;
use subtle::ConstantTimeEq;

pub(super) const SESSION_USERNAME: &str = "store-reviewer";
pub(super) const MARKER_COOKIE: &str = "wecic_store_reviewer";
pub(super) const MARKER_DOMAIN: &str = "store-reviewer.invalid";

pub(super) fn matches_username(config: &PortalReviewerConfig, username: &str) -> bool {
    let configured = config.username.trim();
    !configured.is_empty()
        && !config.password.is_empty()
        && !configured.bytes().all(|byte| byte.is_ascii_digit())
        && bool::from(configured.as_bytes().ct_eq(username.trim().as_bytes()))
}

pub(super) fn matches_password(config: &PortalReviewerConfig, password: &str) -> bool {
    bool::from(config.password.as_bytes().ct_eq(password.as_bytes()))
}

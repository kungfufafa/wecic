use super::PortalError;
use laravel::crypt;
use serde::{Deserialize, Serialize};

pub fn unwrap_php_serialized_string(payload: &str) -> Result<&str, PortalError> {
    let parse = || {
        let (len, quoted) = payload.strip_prefix("s:")?.split_once(":\"")?;
        if len.is_empty() || !len.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let content = quoted.strip_suffix("\";")?;
        (content.len() == len.parse::<usize>().ok()?).then_some(content)
    };
    parse().ok_or(PortalError::InvalidCredentialsPayload)
}

#[derive(Deserialize, Serialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
    pub created_at: String,
}

impl Credentials {
    pub fn decrypt(encrypted: &str) -> Result<Self, PortalError> {
        let serialized =
            crypt::decrypt_string(encrypted).map_err(|_| PortalError::InvalidCredentialsPayload)?;
        serde_json::from_str(unwrap_php_serialized_string(&serialized)?)
            .map_err(|_| PortalError::InvalidCredentialsPayload)
    }

    pub(super) fn encrypt(&self) -> Result<String, PortalError> {
        let json = serde_json::to_string(self).map_err(|_| PortalError::SessionStorage)?;
        crypt::encrypt_string(&format!("s:{}:\"{}\";", json.len(), json))
            .map_err(|_| PortalError::SessionStorage)
    }
}

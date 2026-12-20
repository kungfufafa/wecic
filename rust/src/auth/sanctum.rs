use sha2::{Digest, Sha256};

/// Parsed representation of a Laravel Sanctum bearer token.
///
/// Sanctum issues tokens in the form `<id>|<plaintext>` (for wecic, `<id>|mycic_<random>`),
/// and stores `hash('sha256', $plaintext)` as lowercase hex in `personal_access_tokens.token`.
/// Legacy/unprefixed lookups without `|` are also supported by Sanctum's `findToken()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSanctumToken<'a> {
    pub id: Option<i64>,
    pub plain_text: &'a str,
}

impl<'a> ParsedSanctumToken<'a> {
    /// Parses a raw bearer token string using the same rules as `PersonalAccessToken::findToken`.
    #[must_use]
    pub fn parse(raw: &'a str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 255 {
            return None;
        }

        if let Some((id_str, plain_text)) = raw.split_once('|') {
            let id = id_str.parse::<i64>().ok().filter(|&id| id > 0)?;
            if plain_text.is_empty() {
                return None;
            }

            Some(Self {
                id: Some(id),
                plain_text,
            })
        } else {
            Some(Self {
                id: None,
                plain_text: raw,
            })
        }
    }

    /// Computes the lowercase hex SHA-256 hash matching PHP's `hash('sha256', $plainTextToken)`.
    #[must_use]
    pub fn token_hash(&self) -> String {
        hash_sanctum_token(self.plain_text)
    }

    /// Verifies this parsed token against a stored `personal_access_tokens.token` hex digest
    /// using constant-time byte comparison (matching PHP's `hash_equals`).
    #[must_use]
    pub fn matches_stored_hash(&self, stored_hash: &str) -> bool {
        constant_time_eq(self.token_hash().as_bytes(), stored_hash.as_bytes())
    }
}

/// Computes the SHA-256 lowercase hex digest of a Sanctum plain-text token.
#[must_use]
pub fn hash_sanctum_token(plain_text: &str) -> String {
    let digest = Sha256::digest(plain_text.as_bytes());
    hex::encode(digest)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }

    let mut diff = 0u8;
    for (&lhs, &rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }

    diff == 0
}

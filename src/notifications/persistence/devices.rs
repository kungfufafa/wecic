use laravel::Result;
use laravel::db::{self, Builder};
use laravel::model::row;
use regex::Regex;
use std::io;
use std::sync::LazyLock;

use crate::models::PortalPushToken;

const MAX_PER_OWNER: u64 = 10;

pub(super) fn owned_tokens(owner_hash: &str) -> Builder<PortalPushToken> {
    PortalPushToken::query().filter(PortalPushToken::for_owner(owner_hash))
}

pub async fn list_tokens(owner_hash: &str) -> Result<Vec<PortalPushToken>> {
    owned_tokens(owner_hash)
        .order_by(PortalPushToken::id.asc())
        .get()
        .await
}

pub async fn register_token(
    owner_hash: &str,
    token: &str,
    platform: Option<&str>,
    mobile_session_id: Option<i64>,
) -> Result<PortalPushToken> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(PortalPushToken::TOKEN_PATTERN).unwrap());
    if !TOKEN.is_match(token) {
        return Err(io::Error::other("invalid Expo push token").into());
    }

    db::transaction(async |_| {
        let now = laravel::now().timestamp();
        PortalPushToken::upsert(
            [row!(PortalPushToken {
                owner_hash,
                token,
                platform: platform.map(str::to_owned),
                portal_mobile_session_id: mobile_session_id,
                created_at: now,
                updated_at: now,
            })],
            (PortalPushToken::token,),
            (
                PortalPushToken::owner_hash,
                PortalPushToken::platform,
                PortalPushToken::portal_mobile_session_id,
                PortalPushToken::updated_at,
            ),
        )
        .await?;
        let tokens = owned_tokens(owner_hash)
            .order_by(PortalPushToken::updated_at.desc())
            .order_by(PortalPushToken::id.desc())
            .limit(MAX_PER_OWNER)
            .get()
            .await?;
        let keep: Vec<_> = tokens.iter().map(|device| device.id).collect();
        owned_tokens(owner_hash)
            .filter(PortalPushToken::id.is_not_in(keep))
            .delete()
            .await?;
        owned_tokens(owner_hash)
            .filter(PortalPushToken::token.eq(token))
            .first_or_fail()
            .await
    })
    .await
}

pub async fn delete_token(owner_hash: &str, token: &str) -> Result<bool> {
    let count = owned_tokens(owner_hash)
        .filter(PortalPushToken::token.eq(token))
        .delete()
        .await?;
    Ok(count != 0)
}

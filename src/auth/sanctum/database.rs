use laravel::Result;
use laravel::db::{self, Builder, col, values};
use laravel::time::Timestamp;

use super::{AccessToken, MobileSession, MobileTokenStore};

#[derive(Clone, Copy, Default)]
pub struct DatabaseMobileTokens;

const TOKENABLE_TYPE: &str = r"App\Models\PortalMobileSession";

impl DatabaseMobileTokens {
    async fn find(query: Builder) -> Result<Option<AccessToken>> {
        type TokenRow = (
            i64,
            String,
            i64,
            String,
            Option<Timestamp>,
            Option<Timestamp>,
            Option<Timestamp>,
        );
        let row = query
            .filter(col("tokenable_type").eq(TOKENABLE_TYPE))
            .join(
                "portal_mobile_sessions",
                col("portal_mobile_sessions.id").eq(col("tokenable_id")),
            )
            .select([
                "personal_access_tokens.id",
                "token",
                "tokenable_id",
                "session_id",
                "personal_access_tokens.created_at",
                "expires_at",
                "last_used_at",
            ])
            .first::<TokenRow>()
            .await?;
        Ok(row.map(
            |(id, token_hash, mobile_id, session_id, created_at, expires_at, last_used_at)| {
                AccessToken {
                    id,
                    token_hash,
                    session: MobileSession {
                        id: mobile_id,
                        session_id,
                    },
                    created_at,
                    expires_at,
                    last_used_at,
                }
            },
        ))
    }
}

impl MobileTokenStore for DatabaseMobileTokens {
    async fn find_by_id(&self, id: i64) -> Result<Option<AccessToken>> {
        Self::find(
            db::table("personal_access_tokens").filter(col("personal_access_tokens.id").eq(id)),
        )
        .await
    }

    async fn find_by_hash(&self, hash: &str) -> Result<Option<AccessToken>> {
        Self::find(db::table("personal_access_tokens").filter(col("token").eq(hash))).await
    }

    async fn touch(&self, id: i64, now: Timestamp) -> Result<()> {
        db::table("personal_access_tokens")
            .filter(col("id").eq(id))
            .update(values! { "last_used_at": now, "updated_at": now })
            .await?;
        Ok(())
    }

    async fn revoke_stale(&self, session: &MobileSession) -> Result<()> {
        let id = session.id;
        db::transaction(async move |_| {
            db::table("portal_push_tokens")
                .filter(col("portal_mobile_session_id").eq(id))
                .update(values! {
                    "portal_mobile_session_id": None::<i64>,
                    "updated_at": laravel::now().timestamp()
                })
                .await?;
            db::table("personal_access_tokens")
                .filter(col("tokenable_id").eq(id))
                .filter(col("tokenable_type").eq(TOKENABLE_TYPE))
                .delete()
                .await?;
            db::table("portal_mobile_sessions")
                .filter(col("id").eq(id))
                .delete()
                .await?;
            Ok(())
        })
        .await
    }
}

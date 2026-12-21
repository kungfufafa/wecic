use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::{config::portal::PortalConfig, snapshots::OfflineAccess};

pub(crate) async fn update_offline_background(
    offline: &OfflineAccess,
    owner: &str,
    username: &str,
    password: &str,
    opt_in: Option<bool>,
) -> laravel::Result<()> {
    if opt_in == Some(false) {
        return offline.disable_background_sync(username).await;
    }
    if opt_in == Some(true)
        && offline.background_configured()
        && let Some(mut account) = offline
            .find(owner)
            .await
            .map_err(|error| laravel::Error::new(503, error))?
    {
        let enabled_at = account
            .background_sync_enabled_at
            .unwrap_or_else(|| laravel::now().timestamp());
        account
            .update()
            .credentials(json!({"username":username,"password":password}))
            .background_sync_enabled_at(enabled_at)
            .credentials_rejected_at(None::<Timestamp>)
            .await?;
    }
    Ok(())
}

pub(crate) async fn background_status(
    config: &PortalConfig,
    offline: &OfflineAccess,
    owner: &str,
) -> Value {
    if config.demo {
        return Value::Null;
    }
    offline
        .find(owner)
        .await
        .map(|account| super::sync::status(config, account.as_ref()))
        .unwrap_or(Value::Null)
}

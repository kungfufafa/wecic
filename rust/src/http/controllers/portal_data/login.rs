use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::{
    actions::SipandaiSubmissionService, config::portal::PortalConfig, portal::PortalClient,
    snapshots::OfflineAccess,
};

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

pub(crate) fn flush_after_login(
    config: &PortalConfig,
    owner: String,
    token: String,
    session_id: String,
    verified_hash: Option<String>,
) {
    if !config.outbox.enabled || config.demo {
        return;
    }
    let Ok(client) = PortalClient::new(config.clone()) else {
        return;
    };
    let service = SipandaiSubmissionService::new(client, config);
    let outbox = super::queue::outbox();
    laravel::task::spawn(async move {
        let _ = super::queue::run_submission(move || async move {
            if outbox
                .confirm_after_login(&owner, |binding| verified_hash.as_deref() == Some(binding))
                .await
                .is_ok()
            {
                let _ = outbox
                    .flush(&service, &owner, &token, Some(&session_id))
                    .await;
            }
        })
        .await;
    });
}

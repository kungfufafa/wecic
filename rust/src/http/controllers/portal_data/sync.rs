use chrono::NaiveDate;
use laravel::time::{Dates, ToSpan};

use super::*;
use crate::{
    http::requests::{PortalBackgroundSyncRequest, PortalRefreshRequest},
    models::PortalOfflineAccount,
};

pub(crate) async fn refresh(mut request: Request) -> laravel::Result<Response> {
    let config = laravel::config();
    let domains: Vec<_> = config
        .section::<PortalConfig>()
        .datasets
        .iter()
        .filter(|(_, config)| !config.parameterized)
        .map(|(dataset, _)| dataset.as_str())
        .collect();
    let form = match validate_body::<PortalRefreshRequest>(
        &mut request,
        &RequestContext {
            has_campus_session_token: true,
            refreshable_domains: &domains,
            ..RequestContext::default()
        },
    )
    .await?
    {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    Ok(
        handle(&request, "Gagal menyegarkan data portal", async |context| {
            let mut requested = form.domains;
            let mut seen = std::collections::HashSet::new();
            requested.retain(|domain| seen.insert(domain.clone()));
            let domains = requested.clone();
            laravel::task::spawn(async move {
                for dataset in domains {
                    let _ = context
                        .portal
                        .repository
                        .sync(&context.access, &DatasetKey::unparameterized(dataset))
                        .await;
                }
            });
            Ok(success(
                "Refresh data berjalan di background.",
                json!({"data": {"domains": requested, "status":"queued"}}),
                Value::Null,
            )
            .with_status(202))
        })
        .await,
    )
}

fn available(config: &PortalConfig) -> bool {
    config.archive.enabled && config.background_sync.enabled && !config.demo
}

fn active(config: &PortalConfig, account: Option<&PortalOfflineAccount>) -> bool {
    available(config)
        && account.is_some_and(|account| {
            account.credentials.is_some()
                && account.background_sync_enabled_at.is_some()
                && account.credentials_rejected_at.is_none()
                && account.last_online_login_at
                    >= laravel::now()
                        .minus(i64::from(config.background_sync.credential_days.max(1)).days())
                        .timestamp()
        })
}

pub(super) fn status(config: &PortalConfig, account: Option<&PortalOfflineAccount>) -> Value {
    let background = &config.background_sync;
    let enabled = available(config)
        && account.is_some_and(|account| account.background_sync_enabled_at.is_some());
    let active = active(config, account);
    let rejected = account.is_some_and(|account| account.credentials_rejected_at.is_some());
    let format = |timestamp: laravel::time::Timestamp| {
        timestamp.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
    };
    json!({
        "available": available(config), "enabled": enabled, "active": active,
        "pending_login": enabled && !active && !rejected && account.is_some_and(|account| account.credentials.is_none()),
        "rejected": rejected,
        "interval_minutes": background.interval.max(5),
        "credential_days": background.credential_days.max(1),
        "last_synced_at": account.and_then(|account| account.last_background_sync_at).map(format),
        "last_status": account.and_then(|account| account.last_background_sync_status.as_deref()),
        "last_error": account.and_then(|account| account.last_background_sync_error.as_deref()),
        "courses_enabled": available(config) && background.courses.enabled,
        "courses_interval_minutes": background.courses.interval.max(5),
        "last_course_sync_at": account.and_then(|account| account.last_course_sync_at).map(format),
    })
}

pub(crate) async fn background_sync_status(request: Request) -> Response {
    handle(
        &request,
        "Gagal memuat status sinkronisasi background",
        async |context| {
            let config = laravel::config();
            let account = context.portal.offline.find(context.access.owner()).await?;
            Ok(success(
                "Background sync status retrieved",
                json!({"data": status(config.section::<PortalConfig>(), account.as_ref())}),
                Value::Null,
            ))
        },
    )
    .await
}

pub(crate) async fn background_sync(mut request: Request) -> laravel::Result<Response> {
    let form = match validate_body::<PortalBackgroundSyncRequest>(
        &mut request,
        &RequestContext {
            has_campus_session_token: true,
            ..RequestContext::default()
        },
    )
    .await?
    {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    Ok(handle(&request, "Gagal mengubah sinkronisasi background", async |context| {
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        if form.enabled
            && !context.access.is_offline()
            && context.portal.sessions.get_session(&context.token).await?
                .is_some_and(|session| session.is_reviewer())
        {
            return Ok(error("Sinkronisasi background tidak tersedia untuk akun peninjau.", 409, true));
        }
        let mut account = context.portal.offline.find(context.access.owner()).await?;
        let message = if !form.enabled {
            if let Some(account) = &mut account {
                account.update()
                    .credentials(None::<Value>)
                    .background_sync_enabled_at(None::<laravel::time::Timestamp>)
                    .credentials_rejected_at(None::<laravel::time::Timestamp>)
                    .await?;
            }
            context.portal.sessions.forget_stored_credentials(&context.token).await?;
            "Sinkronisasi background dimatikan dan password tersimpan sudah dihapus."
        } else {
            if !available(config) {
                let message = if config.demo && config.background_sync.enabled && config.archive.enabled {
                    "Sinkronisasi background tidak tersedia untuk akun demo."
                } else {
                    "Sinkronisasi background tidak tersedia di WeCIC ini."
                };
                let mut body = error_envelope(message, true);
                body["data"] = status(config, account.as_ref());
                return Ok(Response::new(Json(body)).with_status(409));
            }
            if !active(config, account.as_ref()) {
                let Some(password) = form.password.filter(|password| !password.is_empty()) else {
                    return Ok(refused("Masukkan password portal untuk menyalakan sinkronisasi background."));
                };
                if context.access.is_offline() {
                    if let Some(hash) = account.as_ref().map(|account| &account.password_hash).filter(|hash| !hash.is_empty())
                        && !laravel::hash::check(&password, hash).await {
                        return Ok(refused("Password tidak cocok dengan password login terakhirmu."));
                    }
                    let mut body = error_envelope("Password belum bisa diperiksa selama mode offline. Coba lagi saat portal kampus bisa diakses.", true);
                    body["data"] = status(config, account.as_ref());
                    return Ok(Response::new(Json(body)).with_status(409));
                }
                let Some(campus) = context.portal.sessions.get_session(&context.token).await? else {
                    return Ok(error("Sesi kampus tidak ditemukan. Silakan masuk lagi.", 401, false));
                };
                if let Some(hash) = account.as_ref().map(|account| &account.password_hash).filter(|hash| !hash.is_empty()) {
                    if !laravel::hash::check(&password, hash).await {
                        return Ok(refused("Password tidak cocok dengan password login terakhirmu."));
                    }
                } else {
                    match context.portal.sessions.create_session(&campus.username, &password, false).await {
                        Ok((checked, _)) => { context.portal.sessions.destroy_session(&checked).await?; }
                        Err(PortalError::CredentialsRefused) => return Ok(refused("Password ditolak portal kampus.")),
                        Err(PortalError::LoginUnconfirmed) => return Ok(error("Portal kampus belum bisa memeriksa password. Coba lagi beberapa saat.", 503, true)),
                        Err(_) => return Ok(error("Portal kampus sedang tidak dapat diakses. Coba lagi beberapa saat.", 503, true)),
                    }
                }
                context.portal.offline.remember_online(&context.token, &password, Some(true)).await?;
                account = context.portal.offline.find(context.access.owner()).await?;
            }
            "Sinkronisasi background dinyalakan. Password portalmu disimpan terenkripsi dan bisa dihapus kapan saja dengan mematikannya."
        };
        Ok(success(message, json!({"data": status(config, account.as_ref())}), Value::Null))
    }).await)
}

fn refused(message: &str) -> Response {
    Response::new(Json(
        json!({"status": "error", "message": message, "errors": {"password": [message]}}),
    ))
    .with_status(422)
}

pub(super) fn local_today() -> NaiveDate {
    (chrono::Utc::now() + chrono::TimeDelta::hours(7)).date_naive()
}

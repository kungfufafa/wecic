use laravel::{
    db::{self, col, values},
    time::{Dates, ToSpan},
};

use super::*;
use crate::{
    auth::sanctum::{MobileSession, hash_sanctum_token},
    config::services::SanctumConfig,
    http::{
        middleware::StartPortalSession,
        rate_limit::mark_failed_login,
        requests::{PortalLoginRequest, PortalTokenLoginRequest},
    },
    snapshots::OfflineLogin,
};

const TOKENABLE: &str = r"App\Models\PortalMobileSession";
const UNREACHABLE: &str = "Portal kampus sedang tidak dapat diakses. Coba lagi beberapa saat.";

pub async fn login(mut request: Request) -> laravel::Result<Response> {
    let mobile = StartPortalSession::is_token_request(&request);
    let validation = RequestContext::default();
    let (username, password, background, device) = if mobile {
        match validate_body::<PortalTokenLoginRequest>(&mut request, &validation).await? {
            Ok(form) => (
                form.username,
                form.password,
                form.background_sync,
                form.device_name,
            ),
            Err(response) => return Ok(response),
        }
    } else {
        match validate_body::<PortalLoginRequest>(&mut request, &validation).await? {
            Ok(form) => (form.username, form.password, form.background_sync, None),
            Err(response) => return Ok(response),
        }
    };
    let portal = request
        .extension::<Arc<PortalData>>()
        .cloned()
        .unwrap_or_else(|| Arc::new(PortalData::new(&laravel::config())));
    let session = PortalSession::of(&request).ok_or_else(|| laravel::abort(500))?;
    let config = laravel::config();
    let portal_config = config.section::<PortalConfig>();
    let username = username.trim();
    let opt_in = background;
    let owner = portal.offline.owner_for_username(username);
    let previous_hash = portal
        .offline
        .find(&owner)
        .await
        .ok()
        .flatten()
        .map(|account| account.password_hash)
        .filter(|hash| !hash.is_empty());
    let (token, user, offline, expiry) = match portal
        .sessions
        .create_session(username, &password, opt_in != Some(false))
        .await
    {
        Ok((token, campus)) => {
            if portal
                .offline
                .remember_online(&token, &password, opt_in)
                .await
                .is_err()
            {
                return Ok(error(
                    "Login gagal. Periksa kembali username dan password Anda.",
                    401,
                    false,
                ));
            }
            (token, json!(campus.user_info), false, campus.expires_at)
        }
        Err(PortalError::Connection | PortalError::InvalidResponse) => {
            match portal.offline.login(username, &password).await {
                Ok(OfflineLogin::Authenticated {
                    session_token,
                    user_info,
                }) => {
                    if let Some(enabled) = opt_in {
                        if enabled && portal.offline.background_configured() {
                            if let Ok(Some(mut account)) = portal
                                .offline
                                .find(&portal.offline.owner_for_username(username))
                                .await
                            {
                                let now = laravel::now().timestamp();
                                let enabled_at = account.background_sync_enabled_at.unwrap_or(now);
                                let _ = account
                                    .update()
                                    .credentials(json!({"username":username,"password":password}))
                                    .background_sync_enabled_at(enabled_at)
                                    .credentials_rejected_at(None::<laravel::time::Timestamp>)
                                    .await;
                            }
                        } else if !enabled
                            && let Ok(Some(mut account)) = portal
                                .offline
                                .find(&portal.offline.owner_for_username(username))
                                .await
                        {
                            let _ = account
                                .update()
                                .credentials(None::<Value>)
                                .background_sync_enabled_at(None::<laravel::time::Timestamp>)
                                .credentials_rejected_at(None::<laravel::time::Timestamp>)
                                .await;
                        }
                    }
                    let seconds = i64::try_from(portal_config.session_idle_timeout.max(1))
                        .unwrap_or(i64::MAX);
                    (
                        session_token,
                        user_info,
                        true,
                        laravel::now().plus(seconds.seconds()).timestamp(),
                    )
                }
                Ok(OfflineLogin::WrongPassword) => {
                    mark_failed_login(&request);
                    return Ok(error(UNREACHABLE, 503, false));
                }
                _ => return Ok(error(UNREACHABLE, 503, false)),
            }
        }
        Err(PortalError::CredentialsRefused | PortalError::LoginUnconfirmed) => {
            mark_failed_login(&request);
            return Ok(error(
                "Login gagal. Periksa kembali username dan password Anda.",
                401,
                false,
            ));
        }
        Err(_) => {
            return Ok(error(
                "Login gagal. Periksa kembali username dan password Anda.",
                401,
                false,
            ));
        }
    };
    if let Some(previous) = session.get::<String>("campus_session_token") {
        let _ = portal.offline.end_offline_session(&previous).await;
    }
    session.regenerate()?;
    let reconnect = offline.then_some("manual");
    session.put("campus_session_token", &token)?;
    session.put("campus_user_info", &user)?;
    session.put("campus_offline", offline)?;
    session.put("campus_offline_reconnect", reconnect)?;
    session.forget("portal_outbox_credential");
    if offline {
        if let Some(hash) = previous_hash {
            session.put("portal_outbox_credential", hash)?;
        }
    } else if portal_config.outbox.enabled {
        let verified_hash = match previous_hash {
            Some(hash) if laravel::hash::check(&password, &hash).await => Some(hash),
            _ => None,
        };
        let session_id = session.id();
        let token = token.clone();
        let service =
            crate::actions::SipandaiSubmissionService::new(portal.client.clone(), portal_config);
        let outbox = super::queue::outbox();
        laravel::task::spawn(async move {
            let _ = super::queue::run_submission(move || async move {
                if outbox
                    .confirm_after_login(&owner, |binding| {
                        verified_hash.as_deref() == Some(binding)
                    })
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
    let background = portal
        .offline
        .find(&portal.offline.owner_for_username(username))
        .await
        .map(|account| super::sync::status(portal_config, account.as_ref()))
        .unwrap_or(Value::Null);
    let mut data = json!({"user_info":user,"offline":offline,"offline_reconnect":reconnect,
        "expires_at":expiry.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        "background_sync":background});
    if mobile {
        let (bearer, binding) = issue_mobile(
            session.id(),
            device.as_deref(),
            StartPortalSession::mobile_session(&request),
        )
        .await?;
        StartPortalSession::bind_mobile_session(&request, Some(binding));
        data["token"] = json!(bearer);
        data["token_type"] = json!("Bearer");
        attach_realtime(&mut data, &session);
    }
    let message = if offline {
        "Portal kampus sedang tidak bisa diakses. Kamu masuk dalam mode offline: data diambil dari arsip WeCIC dan aksi ke portal belum tersedia. Keluar lalu masuk lagi saat portal kampus sudah bisa diakses."
    } else {
        "Login berhasil"
    };
    Ok(success(message, json!({"data":data}), Value::Null))
}

fn attach_realtime(data: &mut Value, session: &PortalSession) {
    use laravel::config::broadcasting::ConnectionConfig;

    let config = laravel::config();
    let broadcasting = &config.broadcasting;
    let realtime = (|| {
        let ConnectionConfig::Reverb(reverb) =
            broadcasting.connections.get(&broadcasting.default)?
        else {
            return None;
        };
        if reverb.key.trim().is_empty() {
            return None;
        }
        let endpoint = url::Url::parse(&reverb.endpoint).ok()?;
        Some(json!({"key":reverb.key,"host":endpoint.host_str()?,
            "port":endpoint.port_or_known_default()?,"scheme":endpoint.scheme()}))
    })();
    data["channel"] = json!(format!("portal.session.{}", session.id()));
    data["realtime"] = json!(realtime);
}

async fn issue_mobile(
    session_id: String,
    device_name: Option<&str>,
    previous: Option<MobileSession>,
) -> laravel::Result<(String, MobileSession)> {
    let config = laravel::config();
    let prefix = &config.section::<SanctumConfig>().token_prefix;
    let plain = format!("{prefix}{}", laravel::str::random(64));
    let hash = hash_sanctum_token(&plain);
    let now = laravel::now().timestamp();
    let (id, token_id) = db::transaction(async |_| {
        let id = db::table("portal_mobile_sessions").insert_get_id(values! {
            "session_id":session_id.as_str(), "device_name":device_name, "created_at":now, "updated_at":now
        }, "id").await?;
        let token_id = db::table("personal_access_tokens").insert_get_id(values! {
            "tokenable_type":TOKENABLE, "tokenable_id":id, "name":"mobile", "token":hash.as_str(),
            "abilities":"[\"*\"]", "last_used_at":now, "created_at":now, "updated_at":now
        }, "id").await?;
        if let Some(previous) = previous {
            db::table("portal_push_tokens").filter(col("portal_mobile_session_id").eq(previous.id))
                .update(values! { "portal_mobile_session_id":id, "updated_at":now }).await?;
            db::table("personal_access_tokens").filter(col("tokenable_type").eq(TOKENABLE))
                .filter(col("tokenable_id").eq(previous.id)).delete().await?;
            db::table("portal_mobile_sessions").filter(col("id").eq(previous.id)).delete().await?;
        }
        Ok((id, token_id))
    }).await?;
    Ok((
        format!("{token_id}|{plain}"),
        MobileSession { id, session_id },
    ))
}

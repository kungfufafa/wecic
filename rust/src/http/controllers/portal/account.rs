use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{self, col};
use laravel::http::{Request, Response};
use laravel::session::{Session, SessionStore};
use laravel::{Result, cache, storage};
use serde_json::{Map, Value, json};

use super::{ENDED_SESSION, NO_SESSION, auth, failure, success, token};
use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::http::middleware::{
    MobileSessionCache, PhpCampusCache, StartPortalSession, php_session,
};
use crate::models::{
    Notebook, PortalArchiveVersion, PortalMobileSession, PortalOutboxItem, PortalPushToken,
};
use crate::snapshots::{ArchivedFileStore, DataArchive, DatasetKey, OfflineAccess, SnapshotStore};

fn owner_sessions(owner: &str) -> String {
    format!("rust_portal_account_sessions:{owner}")
}

pub(super) async fn track(owner: &str, token: &str, session_id: &str, ttl: u64) -> Result<()> {
    let key = owner_sessions(owner);
    use laravel::time::ToSpan;
    cache::lock(&format!("{key}:lock"), 5.seconds())?
        .block(5.seconds())
        .get(|| async {
            let mut sessions = cache::get::<BTreeMap<String, String>>(&key)
                .await?
                .unwrap_or_default();
            sessions.insert(token.into(), session_id.into());
            cache::put(&key, sessions, std::time::Duration::from_secs(ttl)).await
        })
        .await
}

pub(super) async fn forget_passwords(auth: &auth::Auth, token: &str) {
    let _ = auth.sessions.forget_stored_credentials(token).await;
    let config = laravel::config();
    let offline = OfflineAccess::new(
        config.section::<PortalConfig>().clone(),
        auth.sessions.clone(),
        config.app.key.as_deref(),
    );
    if let Ok(Some(session)) = auth.sessions.get_session(token).await {
        let key = owner_sessions(&offline.owner_for_username(&session.username));
        if let Ok(Some(sessions)) = cache::get::<BTreeMap<String, String>>(&key).await {
            for token in sessions.keys() {
                let _ = auth.sessions.forget_stored_credentials(token).await;
            }
        }
    }
}

pub(crate) async fn destroy(mut request: Request) -> Result<Response> {
    let fields = auth::input(&mut request).await?;
    let confirmed = fields.get("confirm").is_some_and(|value| {
        value.as_bool() == Some(true)
            || value.as_i64() == Some(1)
            || matches!(value.as_str(), Some("yes" | "on" | "1" | "true"))
    });
    if !confirmed {
        let message = "Konfirmasi dulu sebelum menghapus akun.";
        return Ok(auth::invalid(
            Map::from_iter([("confirm".into(), json!([message]))]),
            message,
        ));
    }
    let Some((session, token)) = token(&request) else {
        return Ok(failure(NO_SESSION, 401, false));
    };
    let auth = auth::Auth::of(&request)?;
    let Some(campus) = auth.sessions.get_session(&token).await? else {
        return Ok(failure(ENDED_SESSION, 401, false));
    };
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let offline = OfflineAccess::new(
        portal.clone(),
        auth.sessions.clone(),
        config.app.key.as_deref(),
    );
    let owner = offline.owner_for_username(&campus.username);
    let owners = offline.owner_keys_for_username(&campus.username);
    let mut sessions = BTreeMap::new();
    for key in &owners {
        if let Some(tracked) = cache::get::<BTreeMap<String, String>>(&owner_sessions(key)).await? {
            sessions.extend(tracked);
        }
    }
    sessions.insert(token.clone(), session.id());
    let mut mobile_ids: BTreeSet<i64> = PortalPushToken::query()
        .filter(PortalPushToken::owner_hash.is_in(owners.clone()))
        .pluck::<_, Option<i64>>(PortalPushToken::portal_mobile_session_id)
        .await?
        .into_iter()
        .flatten()
        .collect();
    mobile_ids.extend(StartPortalSession::mobile_session(&request).map(|mobile| mobile.id));

    let mut web_ids: BTreeSet<String> = sessions.values().cloned().collect();
    let lifetime = *config.session.lifetime;
    for mobile in PortalMobileSession::query().get().await? {
        if web_ids.contains(&mobile.session_id) || mobile_ids.contains(&mobile.id) {
            mobile_ids.insert(mobile.id);
            web_ids.insert(mobile.session_id);
            continue;
        }
        let (payload, from_php) = match MobileSessionCache
            .read(&mobile.session_id, lifetime)
            .await?
        {
            Some(payload) => (
                serde_json::from_str::<Map<String, Value>>(&payload).ok(),
                false,
            ),
            None => (php_session(&mobile.session_id, lifetime).await?, true),
        };
        let Some(token) = payload
            .as_ref()
            .and_then(|value| value.get("campus_session_token"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let username = match auth.sessions.get_session(token).await? {
            Some(campus) => Some(campus.username),
            None if from_php => config.section::<PhpCampusCache>().username(token).await?,
            None => None,
        };
        if username.is_some_and(|username| offline.owner_for_username(&username) == owner) {
            mobile_ids.insert(mobile.id);
            web_ids.insert(mobile.session_id.clone());
            sessions.insert(token.into(), mobile.session_id);
        }
    }

    let snapshot_store = SnapshotStore::new(portal.sync.snapshot_retention);
    let archive = DataArchive::new(portal.clone());
    let archived_files = ArchivedFileStore::new(portal.archive.files.clone());
    let (mut versions, mut files) = (0, 0);
    for key in &owners {
        crate::actions::erase_local_outbox(key).await?;
        for version in PortalArchiveVersion::query()
            .filter(PortalArchiveVersion::for_owner(key))
            .get()
            .await?
        {
            let dataset = DatasetKey::new(
                version.dataset,
                version
                    .params
                    .and_then(|value| value.as_object().cloned())
                    .unwrap_or_default(),
            );
            snapshot_store.forget(key, &dataset).await?;
        }
        for dataset in portal.datasets.keys() {
            snapshot_store
                .forget(key, &DatasetKey::unparameterized(dataset))
                .await?;
        }
        versions += archive.delete_owner(key).await?;
        files += archived_files.delete_owner(key).await?;
    }
    let notebook_disk = storage::disk(&config.section::<NotebookConfig>().uploads.disk)?;
    let notebooks = Notebook::query()
        .filter(Notebook::owner_hash.is_in(owners.clone()))
        .get()
        .await?;
    for notebook in &notebooks {
        for path in notebook
            .sources()
            .pluck::<_, Option<String>>(crate::models::NotebookSource::disk_path)
            .await?
            .into_iter()
            .flatten()
        {
            notebook_disk.delete(&path).await?;
        }
    }
    let outbox_disk = crate::actions::attachment_disk()?;
    for path in PortalOutboxItem::query()
        .filter(PortalOutboxItem::owner_hash.is_in(owners.clone()))
        .pluck::<_, Option<String>>(PortalOutboxItem::file_path)
        .await?
        .into_iter()
        .flatten()
    {
        outbox_disk.delete(&path).await?;
    }
    let mut deleted = db::transaction(async |_| {
        let mut deleted = Map::new();
        for (key, table) in [
            ("notebooks", "notebooks"),
            ("ai_consents", "notebook_ai_consents"),
            ("ai_settings", "notebook_ai_settings"),
            ("notifications", "portal_notifications"),
            ("outbox", "portal_outbox_items"),
            ("push_tokens", "portal_push_tokens"),
            ("offline_accounts", "portal_offline_accounts"),
        ] {
            let count = db::table(table)
                .filter(col("owner_hash").is_in(owners.clone()))
                .delete()
                .await?;
            deleted.insert(key.into(), json!(count));
        }
        let count = db::table("exam_submission_records")
            .filter(col("username").eq(&campus.username))
            .delete()
            .await?;
        deleted.insert("exam_records".into(), json!(count));
        for id in &mobile_ids {
            auth::revoke(*id).await?;
        }
        deleted.insert("mobile_sessions".into(), json!(mobile_ids.len()));
        Ok::<_, laravel::Error>(deleted)
    })
    .await?;
    for token in sessions.keys() {
        auth.sessions.destroy_session_locally(token).await?;
        offline.end_offline_session(token).await?;
    }
    for id in web_ids {
        MobileSessionCache.destroy(&id).await?;
        db::table("sessions")
            .filter(col("id").eq(&id))
            .delete()
            .await?;
    }
    for key in &owners {
        cache::forget(&owner_sessions(key)).await?;
    }
    deleted.extend([
        ("versions".into(), json!(versions)),
        ("files".into(), json!(files)),
        ("sessions".into(), json!(sessions.len())),
    ]);
    StartPortalSession::bind_mobile_session(&request, None);
    if let Some(cookie) = request.extension::<Session>() {
        cookie.invalidate()?;
        cookie.regenerate_token()?;
    } else {
        session.flush();
    }
    crate::jobs::record_broadcast(
        &format!("portal-session.{}", session.id()),
        "session.status",
        json!({"type":"logged_out","message":"Akun WeCIC kamu sudah dihapus.","level":"warning"}),
    )
    .await?;
    Ok(success(
        "Akun WeCIC dan semua datamu sudah dihapus.",
        Some(Value::Object(deleted)),
        false,
    ))
}

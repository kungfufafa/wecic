use std::collections::HashSet;
use std::sync::LazyLock;

use laravel::Result;
use laravel::db::{self, col, values};
use laravel::http::{Request, Response};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::auth::{Auth, date, input, invalid};
use super::{ENDED_SESSION, NO_SESSION, failure, success, token};
use crate::config::portal::PortalConfig;
use crate::http::middleware::StartPortalSession;
use crate::models::{PortalNotification, PortalPushToken};

pub(super) async fn owner(auth: &Auth, token: &str) -> Result<Option<String>> {
    if let Some(owner) = auth.offline_owner(token).await? {
        return Ok(Some(owner));
    }
    let Some(campus) = auth.sessions.get_session(token).await? else {
        return Ok(None);
    };
    let config = laravel::config();
    let archive = &config.section::<PortalConfig>().archive;
    let pinned = archive.owner_key.as_deref().filter(|key| !key.is_empty());
    let app_key = config.app.key.as_deref().filter(|key| !key.is_empty());
    let key = pinned.or(app_key).unwrap_or("campus-observability");
    let username = campus.username.trim().to_ascii_lowercase();
    let owner = owner_hash(key, &username);
    let mut seen = HashSet::from([key]);
    for previous in archive
        .previous_owner_keys
        .iter()
        .map(String::as_str)
        .chain(app_key.filter(|_| pinned.is_some()))
        .chain(config.app.previous_keys.iter().map(String::as_str))
    {
        if !previous.is_empty()
            && seen.insert(previous)
            && let Err(error) =
                adopt_notification_owner(&owner_hash(previous, &username), &owner).await
        {
            laravel::report(error);
        }
    }
    Ok(Some(owner))
}

fn owner_hash(key: &str, username: &str) -> String {
    format!(
        "student_{}",
        hex::encode(&hmac_sha256(key.as_bytes(), username.as_bytes())[..8])
    )
}

async fn adopt_notification_owner(from: &str, to: &str) -> Result<()> {
    if from == to {
        return Ok(());
    }
    db::transaction(async |_| {
        let legacy = PortalNotification::query().filter(PortalNotification::for_owner(from));
        if legacy.exists().await? {
            let taken = PortalNotification::query()
                .filter(PortalNotification::for_owner(to))
                .pluck(PortalNotification::dedupe_key)
                .await?;
            for keys in taken.chunks(500) {
                PortalNotification::query()
                    .filter(PortalNotification::for_owner(from))
                    .filter(PortalNotification::dedupe_key.is_in(keys.iter().map(String::as_str)))
                    .delete()
                    .await?;
            }
            legacy.update().owner_hash(to).await?;
        }
        db::table("portal_push_tokens")
            .filter(col("owner_hash").eq(from))
            .update(values! { "owner_hash": to })
            .await?;
        Ok(())
    })
    .await
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let hashed_key;
    let key = if key.len() > 64 {
        hashed_key = Sha256::digest(key);
        hashed_key.as_slice()
    } else {
        key
    };
    let mut inner = [0x36; 64];
    let mut outer = [0x5c; 64];
    for (i, byte) in key.iter().enumerate() {
        inner[i] ^= byte;
        outer[i] ^= byte;
    }
    let mut hash = Sha256::new();
    hash.update(inner);
    hash.update(message);
    let digest = hash.finalize_reset();
    hash.update(outer);
    hash.update(digest);
    hash.finalize().into()
}

async fn controller(
    request: Request,
    message: &str,
    action: impl AsyncFnOnce(String) -> Result<Response>,
) -> Response {
    let Some((_, token)) = token(&request) else {
        return failure(NO_SESSION, 401, false);
    };
    let auth = Auth::of(&request);
    let owner = match auth {
        Ok(auth) => owner(&auth, &token).await,
        Err(error) => Err(error),
    };
    let result = match owner {
        Ok(Some(owner)) => action(owner).await,
        Ok(None) => return failure(ENDED_SESSION, 401, false),
        Err(error) => Err(error),
    };
    result.unwrap_or_else(|error| {
        laravel::report(error);
        failure(&format!("{message}. Coba lagi beberapa saat."), 500, false)
    })
}

async fn count(owner: &str) -> Result<u64> {
    PortalNotification::query()
        .filter(PortalNotification::for_owner(owner))
        .filter(PortalNotification::unread())
        .count()
        .await
}

fn notification_json(row: PortalNotification) -> Value {
    json!({
        "id": row.id,
        "type": row.r#type,
        "dataset": row.dataset,
        "title": row.title,
        "body": row.body,
        "url": row.url,
        "urgency": row.urgency,
        "created_at": row.created_at.map(date),
        "read_at": row.read_at.map(date),
        "is_read": row.read_at.is_some(),
    })
}

#[derive(Default)]
struct Validation {
    errors: Map<String, Value>,
    first: Option<&'static str>,
}

impl Validation {
    fn error(&mut self, key: impl Into<String>, message: &'static str) {
        self.first.get_or_insert(message);
        self.errors.insert(key.into(), json!([message]));
    }

    fn integer(
        &mut self,
        key: &str,
        value: Option<&Value>,
        messages: [&'static str; 2],
    ) -> Option<i64> {
        match value.map(integer) {
            Some(Some(value)) if value >= 1 => Some(value),
            Some(Some(_)) => {
                self.error(key, messages[1]);
                None
            }
            Some(None) => {
                self.error(key, messages[0]);
                None
            }
            None => None,
        }
    }

    fn response(self) -> Option<Response> {
        self.first.map(|first| invalid(self.errors, first))
    }
}

fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

pub(crate) async fn index(mut request: Request) -> Result<Response> {
    let mut fields = input(&mut request).await?;
    if let Some(query) = request.uri().query() {
        let mut query_fields = Map::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            query_fields.insert(key.into_owned(), Value::String(value.into_owned()));
        }
        for (key, value) in query_fields {
            fields.entry(key).or_insert(value);
        }
    }
    let mut validation = Validation::default();
    let unread = match fields.get("unread") {
        Some(Value::Bool(value)) => *value,
        Some(value) if value.as_str() == Some("0") || value.as_i64() == Some(0) => false,
        Some(value) if value.as_str() == Some("1") || value.as_i64() == Some(1) => true,
        None => false,
        _ => {
            validation.error("unread", "Filter belum dibaca harus true atau false.");
            false
        }
    };
    let limit = validation.integer(
        "limit",
        fields.get("limit"),
        [
            "Jumlah notifikasi harus berupa angka.",
            "Jumlah notifikasi minimal 1.",
        ],
    );
    if limit.is_some_and(|limit| limit > 50) {
        validation.error("limit", "Jumlah notifikasi maksimal 50.");
    }
    let before = validation.integer(
        "before",
        fields.get("before"),
        [
            "Penanda halaman harus berupa angka.",
            "Penanda halaman minimal 1.",
        ],
    );
    if let Some(response) = validation.response() {
        return Ok(response);
    }
    let limit = limit.map_or_else(
        || {
            laravel::config()
                .section::<PortalConfig>()
                .notifications
                .page_size
        },
        |limit| limit as usize,
    );
    Ok(
        controller(request, "Gagal memuat notifikasi", async |owner| {
            let mut query =
                PortalNotification::query().filter(PortalNotification::for_owner(&owner));
            if unread {
                query = query.filter(PortalNotification::unread());
            }
            if let Some(before) = before {
                query = query.filter(PortalNotification::id.lt(before));
            }
            let mut rows = query
                .order_by(PortalNotification::id.desc())
                .limit(limit.saturating_add(1) as u64)
                .get()
                .await?;
            let has_more = rows.len() > limit;
            rows.truncate(limit);
            let next_before = rows.last().filter(|_| has_more).map(|row| row.id);
            let items: Vec<_> = rows.into_iter().map(notification_json).collect();
            Ok(success(
                "Notifications retrieved successfully",
                Some(json!({
                    "items": items, "unread_count": count(&owner).await?,
                    "has_more": has_more, "next_before": next_before,
                })),
                true,
            ))
        })
        .await,
    )
}

pub(crate) async fn unread_count(request: Request) -> Response {
    controller(request, "Gagal menghitung notifikasi", async |owner| {
        Ok(success(
            "Unread notifications counted",
            Some(json!({"unread_count": count(&owner).await?})),
            true,
        ))
    })
    .await
}

pub(crate) async fn mark_read(mut request: Request) -> Result<Response> {
    let fields = input(&mut request).await?;
    let mut validation = Validation::default();
    let all = fields.get("all").is_some_and(|all| {
        all.as_bool() == Some(true)
            || all.as_i64() == Some(1)
            || matches!(all.as_str(), Some("true" | "1" | "on" | "yes"))
    });
    let mut ids = Vec::new();
    match fields.get("ids") {
        None if fields.get("all").is_none_or(Value::is_null) => validation.error(
            "ids",
            "Pilih notifikasi yang ingin ditandai, atau kirim all=true.",
        ),
        None => {}
        Some(Value::Array(items)) => {
            if items.is_empty() {
                validation.error(
                    "ids",
                    if fields.get("all").is_none_or(Value::is_null) {
                        "Pilih notifikasi yang ingin ditandai, atau kirim all=true."
                    } else {
                        "Pilih minimal satu notifikasi."
                    },
                );
            } else if items.len() > 100 {
                validation.error("ids", "Maksimal 100 notifikasi sekaligus.");
            }
        }
        Some(_) => validation.error("ids", "Daftar notifikasi tidak valid."),
    }
    if fields.contains_key("all") && !all {
        validation.error("all", "Nilai all harus true.");
    }
    let up_to = validation.integer(
        "up_to",
        fields.get("up_to"),
        [
            "Batas notifikasi harus berupa angka.",
            "Batas notifikasi tidak valid.",
        ],
    );
    if let Some(items) = fields.get("ids").and_then(Value::as_array) {
        for (i, item) in items.iter().enumerate() {
            if let Some(id) = validation.integer(
                &format!("ids.{i}"),
                Some(item),
                [
                    "Id notifikasi harus berupa angka.",
                    "Id notifikasi tidak valid.",
                ],
            ) {
                ids.push(id);
            }
        }
    }
    if let Some(response) = validation.response() {
        return Ok(response);
    }
    Ok(
        controller(request, "Gagal menandai notifikasi", async move |owner| {
            let mut query = PortalNotification::query()
                .filter(PortalNotification::for_owner(&owner))
                .filter(PortalNotification::unread());
            if !all {
                query = query.filter(PortalNotification::id.is_in(ids));
            }
            if let Some(up_to) = up_to {
                query = query.filter(PortalNotification::id.le(up_to));
            }
            let updated = query.update().read_at(laravel::now().timestamp()).await?;
            Ok(success(
                "Notifications marked as read",
                Some(json!({
                    "updated": updated, "unread_count": count(&owner).await?,
                })),
                true,
            ))
        })
        .await,
    )
}

static PUSH_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(PortalPushToken::TOKEN_PATTERN).unwrap());

fn push_token<'a>(fields: &'a Map<String, Value>, validation: &mut Validation) -> Option<&'a str> {
    match fields.get("token") {
        None | Some(Value::Null) => {
            validation.error("token", "Token push perangkat wajib diisi.");
            None
        }
        Some(Value::String(token)) if token.trim().is_empty() => {
            validation.error("token", "Token push perangkat wajib diisi.");
            None
        }
        Some(Value::String(token)) if token.chars().count() <= 255 => {
            let token = token.trim();
            if !PUSH_TOKEN.is_match(token) {
                validation.error(
                    "token",
                    "Token push harus berupa token Expo (ExponentPushToken[...]).",
                );
            }
            Some(token)
        }
        _ => {
            validation.error("token", "Token push perangkat tidak valid.");
            None
        }
    }
}

pub(crate) async fn register_device(mut request: Request) -> Result<Response> {
    let fields = input(&mut request).await?;
    let mut validation = Validation::default();
    let push = push_token(&fields, &mut validation);
    let platform = match fields.get("platform") {
        None | Some(Value::Null) => None,
        Some(Value::String(platform)) => match platform.trim() {
            "" => None,
            value @ ("ios" | "android" | "web") => Some(value),
            _ => {
                validation.error("platform", "Platform harus ios, android, atau web.");
                None
            }
        },
        _ => {
            validation.error("platform", "The platform field must be a string.");
            None
        }
    };
    if let Some(response) = validation.response() {
        return Ok(response);
    }
    let mobile_id = StartPortalSession::mobile_session(&request).map(|mobile| mobile.id);
    Ok(controller(request, "Gagal mendaftarkan perangkat", async |owner| {
        let now = laravel::now().timestamp();
        db::transaction(async |_| {
            db::table("portal_push_tokens").upsert(values! {
                "owner_hash": &owner, "token": push, "platform": platform,
                "portal_mobile_session_id": mobile_id, "created_at": now, "updated_at": now,
            }, ["token"], ["owner_hash", "platform", "portal_mobile_session_id", "updated_at"]).await?;
            let keep: Vec<i64> = PortalPushToken::query().filter(PortalPushToken::for_owner(&owner))
                .order_by(PortalPushToken::updated_at.desc()).order_by(PortalPushToken::id.desc())
                .limit(10).pluck(PortalPushToken::id).await?;
            PortalPushToken::query().filter(PortalPushToken::for_owner(&owner))
                .filter(PortalPushToken::id.is_not_in(keep)).delete().await?;
            Ok(())
        }).await?;
        Ok(success("Perangkat terdaftar untuk notifikasi push.", Some(json!({
            "platform": platform, "registered_at": date(now),
        })), true))
    }).await)
}

pub(crate) async fn forget_device(mut request: Request) -> Result<Response> {
    let fields = input(&mut request).await?;
    let mut validation = Validation::default();
    let push = push_token(&fields, &mut validation);
    if let Some(response) = validation.response() {
        return Ok(response);
    }
    Ok(
        controller(request, "Gagal menghapus perangkat", async |owner| {
            let removed = db::table("portal_push_tokens")
                .filter(col("owner_hash").eq(owner))
                .filter(col("token").eq(push))
                .delete()
                .await?;
            Ok(success(
                "Token push dihapus.",
                Some(json!({"removed": removed})),
                true,
            ))
        })
        .await,
    )
}

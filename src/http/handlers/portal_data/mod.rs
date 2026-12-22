use std::sync::{Arc, LazyLock};

use laravel::{
    config::Config,
    http::{Json, Middleware, Next, Request, Response},
};
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    config::portal::PortalConfig,
    http::{
        middleware::{PortalSession, PortalSessionStatus, error_envelope},
        requests::{FormRequest, Input, RequestContext, Uploads},
    },
    portal::{PortalClient, PortalError, PortalSessionManager},
    snapshots::{
        DatasetAccess, DatasetKey, DatasetRead, DatasetRepository, OfflineAccess,
        PortalDatasetBuilder, SnapshotError,
    },
};

mod academic;
mod actions;
mod announcements;
mod archive;
mod campus;
mod dashboard;
mod library;
pub(crate) mod login;
mod queue;
mod readiness;
mod reads;
mod submissions;
mod support;
mod sync;
#[cfg(all(test, feature = "sqlite"))]
mod tests;
pub(crate) use academic::*;
pub(crate) use actions::*;
pub(crate) use announcements::*;
pub(crate) use archive::*;
pub(crate) use campus::*;
pub(crate) use dashboard::*;
pub(crate) use library::*;
pub(crate) use queue::*;
pub(crate) use readiness::*;
pub(crate) use reads::*;
pub(crate) use submissions::*;
pub(crate) use support::*;
pub(crate) use sync::*;

pub(crate) struct PortalData {
    offline: OfflineAccess,
    repository: DatasetRepository<PortalDatasetBuilder>,
    sessions: PortalSessionManager,
    client: PortalClient,
}

impl PortalData {
    pub(crate) fn new(config: &Config) -> Self {
        let portal = config.section::<PortalConfig>().clone();
        let client =
            PortalClient::new(portal.clone()).expect("invalid campus portal configuration");
        let sessions = PortalSessionManager::new(client.clone());
        Self {
            offline: OfflineAccess::new(
                portal.clone(),
                sessions.clone(),
                config.app.key.as_deref(),
            ),
            repository: DatasetRepository::new(
                portal.clone(),
                PortalDatasetBuilder::new(portal, client.clone(), sessions.clone()),
            ),
            sessions,
            client,
        }
    }
}

impl PortalSessionStatus for PortalData {
    async fn validate_session(&self, token: &str) -> laravel::Result<bool> {
        match self.offline.access(token).await {
            Ok(access) if access.is_offline() => self
                .offline
                .find(access.owner())
                .await
                .map(|account| account.is_some())
                .map_err(|error| laravel::Error::new(503, error)),
            Ok(_) => Ok(true),
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => Ok(false),
            Err(error) => Err(laravel::Error::new(503, error)),
        }
    }

    async fn is_session_usable(&self, token: &str) -> laravel::Result<bool> {
        self.validate_session(token).await
    }

    async fn is_offline_session(&self, token: Option<&str>) -> laravel::Result<bool> {
        let Some(token) = token else {
            return Ok(false);
        };
        match self.offline.access(token).await {
            Ok(access) => Ok(access.is_offline()),
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => Ok(false),
            Err(error) => Err(laravel::Error::new(503, error)),
        }
    }

    async fn offline_reconnect_mode(&self, _: &str) -> laravel::Result<Option<String>> {
        Ok(Some("manual".into()))
    }
}

pub(crate) struct InjectPortalData(pub(crate) Arc<PortalData>);

impl Middleware for InjectPortalData {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        request.extensions_mut().insert(self.0.clone());
        Ok(next.run(request).await)
    }
}

struct Context {
    portal: Arc<PortalData>,
    access: DatasetAccess,
    fresh: bool,
    token: String,
    session_id: Option<String>,
}

type Outcome = Result<Response, SnapshotError>;

impl Context {
    async fn read(&self, dataset: &str, params: Value) -> Result<DatasetRead, SnapshotError> {
        let read = self
            .portal
            .repository
            .read(&self.access, &key(dataset, params.clone()), self.fresh)
            .await?;
        if !self.access.is_offline() && read.meta["status"] == "stale" {
            let _ = self.queue_dataset_refresh(dataset, params).await;
        }
        Ok(read)
    }

    async fn peek(&self, dataset: &str, params: Value) -> Result<DatasetRead, SnapshotError> {
        self.portal
            .repository
            .peek(&self.access, &key(dataset, params))
            .await
    }

    async fn secondary(&self, dataset: &str, params: Value) -> Result<DatasetRead, SnapshotError> {
        let read = self.peek(dataset, params.clone()).await?;
        self.queue_dataset_refresh(dataset, params).await?;
        Ok(read)
    }

    async fn queue_dataset_refresh(
        &self,
        dataset: &str,
        params: Value,
    ) -> Result<bool, SnapshotError> {
        let portal = self.portal.clone();
        let session_id = self.session_id.clone();
        let dataset_name = dataset.to_owned();
        self.portal
            .repository
            .queue_refresh(
                &self.access,
                &key(dataset, params),
                move |request| async move {
                    laravel::task::spawn(async move {
                        if portal.repository.run_refresh(request).await.is_ok()
                            && let Some(session_id) = session_id
                        {
                            broadcast_invalidation(&session_id, &[dataset_name.as_str()], &[], &[])
                                .await;
                        }
                    });
                    Ok(())
                },
            )
            .await
    }

    async fn announce_invalidation(
        &self,
        datasets: &[&str],
        extra_cache_keys: &[String],
        extra_sync_keys: &[&str],
    ) {
        let Some(session_id) = self.session_id.as_deref() else {
            return;
        };
        broadcast_invalidation(session_id, datasets, extra_cache_keys, extra_sync_keys).await;
    }
}

async fn broadcast_invalidation(
    session_id: &str,
    datasets: &[&str],
    extra_cache_keys: &[String],
    extra_sync_keys: &[&str],
) {
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let mut cache_keys = Vec::new();
    let mut sync_keys = Vec::new();
    for dataset in datasets {
        if let Some(entry) = portal.datasets.get(*dataset) {
            for key in &entry.cache_keys {
                if !cache_keys.contains(key) {
                    cache_keys.push(key.clone());
                }
            }
            for key in &entry.sync_keys {
                if !sync_keys.contains(key) {
                    sync_keys.push(key.clone());
                }
            }
        }
    }
    for key in extra_cache_keys {
        if !key.is_empty() && !cache_keys.contains(key) {
            cache_keys.push(key.clone());
        }
    }
    for key in extra_sync_keys {
        if !key.is_empty() && !sync_keys.iter().any(|existing| existing == key) {
            sync_keys.push((*key).to_owned());
        }
    }
    if cache_keys.is_empty() && sync_keys.is_empty() {
        return;
    }
    let payload = json!({
        "occurred_at": laravel::now().timestamp().strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        "cache_keys": cache_keys,
        "sync_keys": sync_keys,
    });
    let _ = laravel::broadcast::private(format!("portal.session.{session_id}"))
        .send_now("portal.data.invalidated", payload)
        .await;
}

fn key(dataset: &str, params: Value) -> DatasetKey {
    DatasetKey::new(dataset, params.as_object().cloned().unwrap_or_default())
}

async fn handle(
    request: &Request,
    failure: &'static str,
    callback: impl AsyncFnOnce(Context) -> Outcome,
) -> Response {
    let Some(session) = PortalSession::of(request) else {
        return error(
            "Sesi kampus tidak ditemukan. Silakan masuk lagi.",
            401,
            false,
        );
    };
    let Some(token) = session.get::<String>("campus_session_token") else {
        return error(
            "Sesi kampus tidak ditemukan. Silakan masuk lagi.",
            401,
            false,
        );
    };
    let session_id = Some(session.id());
    let portal = request
        .extension::<Arc<PortalData>>()
        .expect("portal data routes are configured")
        .clone();
    let fresh = query(request)
        .get("fresh")
        .and_then(Value::as_str)
        .is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
    let result = match portal.offline.access(&token).await {
        Ok(access) => {
            callback(Context {
                portal,
                access,
                fresh,
                token,
                session_id,
            })
            .await
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(response) => response,
        Err(SnapshotError::Offline) => {
            let mut body = error_envelope(
                "Data ini belum tersimpan di arsip WeCIC, jadi belum bisa dibuka selama mode offline.",
                true,
            );
            body["meta"]["offline"] = json!(true);
            Response::new(Json(body)).with_status(503)
        }
        Err(SnapshotError::Portal(PortalError::SessionExpired)) => {
            session.forget("campus_session_token");
            session.forget("campus_user_info");
            error(
                "Sesi kampus sudah berakhir. Silakan masuk lagi.",
                401,
                false,
            )
        }
        Err(_) => error(&format!("{failure}. Coba lagi beberapa saat."), 500, false),
    }
}

fn error(message: &str, status: u16, valid: bool) -> Response {
    Response::new(Json(error_envelope(message, valid))).with_status(status)
}

fn success(message: &str, mut payload: Value, meta: Value) -> Response {
    let mut envelope = error_envelope(message, true);
    envelope["status"] = json!("success");
    if let Some(meta) = meta.as_object() {
        envelope["meta"]
            .as_object_mut()
            .unwrap()
            .extend(meta.clone());
    }
    if let Some(fields) = payload.as_object_mut() {
        envelope.as_object_mut().unwrap().append(fields);
    }
    Response::new(Json(envelope))
}

fn strip_write_links(value: &mut Value) {
    static WRITE_EFFECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)(?:[?&]act=(?:jobdel|jobdelujian|kesesuaian|delskkm|hapusskkm|editskkm|addskkm|kuesionerform|passwordact|sentujian|sent|actabsen)\b|[?&]mod=(?:logout|loginact)\b|loginact\.php|controllers/logout\.php)"
    ).unwrap()
    });
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip_write_links),
        Value::Object(fields) => fields.values_mut().for_each(strip_write_links),
        Value::String(text)
            if !text.contains(char::is_whitespace) && WRITE_EFFECT.is_match(text) =>
        {
            *value = Value::Null
        }
        _ => {}
    }
}

fn empty_array(value: &Value) -> Value {
    if value.is_null() {
        json!([])
    } else {
        value.clone()
    }
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn query(request: &Request) -> Input {
    laravel::axum::extract::Query::<std::collections::HashMap<String, String>>::try_from_uri(
        request.uri(),
    )
    .map(|values| {
        values
            .0
            .into_iter()
            .map(|(key, value)| (key, Value::String(value)))
            .collect()
    })
    .unwrap_or_default()
}

fn validate_query<T: FormRequest>(
    request: &Request,
    route_keys: &[&str],
) -> Result<T, Box<Response>> {
    let query = query(request);
    let context = RequestContext {
        method: request.method().clone(),
        route: route_keys
            .iter()
            .filter_map(|key| Some((key.to_string(), json!(request.route(key)?))))
            .collect(),
        query: query.clone(),
        has_campus_session_token: true,
        ..RequestContext::default()
    };
    T::validate_input(query, &Uploads::new(), &context).map_err(|errors| {
        Box::new(Response::new(Json(T::error_body(&errors, &context))).with_status(errors.status()))
    })
}

async fn validate_body<T: FormRequest>(
    request: &mut Request,
    context: &RequestContext<'_>,
) -> laravel::Result<Result<T, Response>> {
    request.load_input().await?;
    let mut fields = query(request);
    fields.extend(request.parse::<Input>()?);
    let mut uploads = Uploads::new();
    if T::RULES
        .iter()
        .any(|(field, rules)| *field == "attachment" && rules.contains(&"file"))
        && let Ok(AttachmentInput {
            attachment: Some(file),
        }) = request.validate::<AttachmentInput>().await
    {
        uploads.insert("attachment".into(), file);
    }
    Ok(
        T::validate_input(fields, &uploads, context).map_err(|errors| {
            Response::new(Json(T::error_body(&errors, context))).with_status(errors.status())
        }),
    )
}

#[laravel::input]
#[validate(anyone)]
struct AttachmentInput {
    attachment: Option<laravel::http::UploadedFile>,
}

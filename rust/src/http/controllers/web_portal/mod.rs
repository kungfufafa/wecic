pub(crate) mod announcements;
pub(crate) mod archive;

#[cfg(all(test, feature = "sqlite"))]
mod tests;

use laravel::http::{Middleware, Next, Redirect, Request, Response};
use laravel::view::{View, view};
use laravel::{Result, abort, abort_unless};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::portal::PortalConfig;
use crate::http::errors::navigation_error_page;
use crate::portal::{PortalClient, PortalError, PortalSessionManager};
use crate::snapshots::{DatasetAccess, OfflineAccess, SnapshotError};

pub(crate) struct RequireCampus;

impl Middleware for RequireCampus {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        let session = request.session()?;
        let Some(token) = session
            .get::<String>("campus_session_token")
            .filter(|token| !token.is_empty())
        else {
            return Ok(redirect_to_login(session));
        };

        let config = laravel::config();
        let portal = config.section::<PortalConfig>();
        let Ok(client) = PortalClient::new(portal.clone()) else {
            return Ok(session_check_failed());
        };
        let offline = OfflineAccess::new(
            portal.clone(),
            PortalSessionManager::new(client),
            config.app.key.as_deref(),
        );
        let access = match offline.access(&token).await {
            Ok(access) => access,
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => {
                return Ok(redirect_to_login(session));
            }
            Err(_) => return Ok(session_check_failed()),
        };

        session.put("campus_offline", access.is_offline());
        session.put(
            "campus_offline_reconnect",
            access.is_offline().then_some("manual"),
        );
        request.extensions_mut().insert(access);
        Ok(next.run(request).await)
    }
}

fn redirect_to_login(session: &laravel::session::Session) -> Response {
    for attribute in [
        "campus_session_token",
        "campus_user_info",
        "campus_offline",
        "campus_offline_reconnect",
    ] {
        session.forget(attribute);
    }
    Response::new(Redirect::to("/login"))
}

fn session_check_failed() -> Response {
    navigation_error_page(
        "Layanan tidak tersedia",
        "Sesi kampus belum bisa diperiksa. Coba lagi sebentar.",
        503,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum ValidatePage {
    Krs,
    Announcement,
    Archive,
    ArchiveVersion,
}

impl Middleware for ValidatePage {
    async fn handle(&self, request: Request, next: Next) -> Result<Response> {
        let valid = match self {
            Self::Krs => request.route("id").is_some_and(numeric),
            Self::Announcement => request.route("id").is_some_and(|id| lower_hex(id, 40)),
            Self::Archive => request.route("dataset").is_some_and(|dataset| {
                !dataset.is_empty()
                    && dataset
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
            }),
            Self::ArchiveVersion => request.route("version").is_some_and(numeric),
        };
        abort_unless(valid, 404)?;
        Ok(next.run(request).await)
    }
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn access(request: &Request) -> Result<&DatasetAccess> {
    request
        .extension::<DatasetAccess>()
        .ok_or_else(|| abort(500))
}

pub(crate) fn view_context(request: &Request) -> Result<Value> {
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let owner = access(request)?.owner();
    let cache_owner = Sha256::digest(format!("device-cache|{owner}"));
    Ok(json!({
        "app_name": config.app.name,
        "app_timezone": "Asia/Jakarta",
        "campus_base": portal.base_url,
        "session_id": request.session()?.id(),
        "cache_owner": hex::encode(&cache_owner[..16]),
        "refreshable_datasets": portal.datasets.iter()
            .filter_map(|(name, settings)| (!settings.parameterized).then_some(name))
            .collect::<Vec<_>>(),
    }))
}

fn render(request: &Request, template: &str, values: Value) -> Result<View> {
    let mut context = view_context(request)?;
    if let (Some(context), Value::Object(values)) = (context.as_object_mut(), values) {
        context.extend(values);
    }
    Ok(view(template, context))
}

fn query(request: &Request, name: &str) -> Option<String> {
    url::form_urlencoded::parse(request.uri().query()?.as_bytes())
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .last()
}

macro_rules! pages {
    ($($handler:ident => $template:literal),+ $(,)?) => {
        $(pub(crate) async fn $handler(request: Request) -> Result<View> {
            render(&request, $template, Value::Null)
        })+
    };
}

pages! {
    profile => "profile",
    finance => "finance.index",
    classes => "classes.index",
    exams => "exams.index",
    grades => "academic.grades",
    transcript => "academic.transcript",
    announcements => "announcements.index",
    skkm => "skkm.index",
    thesis => "thesis.index",
    library => "library.index",
    library_theses => "library.theses",
    more => "more",
    account_delete => "account.delete",
    notifications => "notifications.index",
}

pub(crate) async fn dashboard(request: Request) -> Result<View> {
    use chrono::{Datelike, FixedOffset, Utc};

    let days = [
        "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu",
    ];
    let months = [
        "Januari",
        "Februari",
        "Maret",
        "April",
        "Mei",
        "Juni",
        "Juli",
        "Agustus",
        "September",
        "Oktober",
        "November",
        "Desember",
    ];
    let today = Utc::now().with_timezone(&FixedOffset::east_opt(7 * 3600).expect("Jakarta offset"));
    let date = format!(
        "{}, {} {} {}",
        days[today.weekday().num_days_from_monday() as usize],
        today.day(),
        months[today.month0() as usize],
        today.year()
    );
    render(&request, "dashboard", json!({ "dashboard_date": date }))
}

pub(crate) async fn class(request: Request) -> Result<View> {
    render(
        &request,
        "classes.show",
        json!({
            "id": request.route("id"),
            "dosenId": query(&request, "dosen_id"),
            "courseId": query(&request, "course_id"),
        }),
    )
}

pub(crate) async fn meeting(request: Request) -> Result<View> {
    render(
        &request,
        "meetings.show",
        json!({
            "meetingId": request.route("meeting_id"),
            "coursesId": query(&request, "courses_id").or_else(|| query(&request, "course_id")),
        }),
    )
}

pub(crate) async fn exam(request: Request) -> Result<View> {
    render(&request, "exams.show", json!({"id": request.route("id")}))
}

pub(crate) async fn krs(request: Request) -> Result<View> {
    render(
        &request,
        "academic.krs",
        json!({"tab": query(&request, "tab")}),
    )
}

pub(crate) async fn krs_detail(request: Request) -> Result<View> {
    render(
        &request,
        "academic.krs-show",
        json!({"id": request.route("id")}),
    )
}

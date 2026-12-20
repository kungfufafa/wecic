use std::sync::LazyLock;

use laravel::Result;
use laravel::axum::body::{Body, to_bytes};
use laravel::errors::Errors;
use laravel::http::{
    HeaderValue, Json, Method, Middleware, Next, Request, Response, StatusCode, header,
};
use regex::Regex;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(crate) struct PageNavigation;

#[derive(Clone, Copy)]
struct ClientAskedForJson(bool);

#[derive(Clone, Copy)]
struct FrameworkError {
    matched_route: bool,
    page: bool,
}

static FRAMEWORK_DEFAULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:Too Many Attempts\.|Server Error|Service Unavailable|CSRF token mismatch\.|Unauthenticated\.|Unauthorized|Forbidden|This action is unauthorized\.|Not Found\.?|No query results for model .*|The route .* could not be found\.|Method Not Allowed|The \S+ method is not supported for route .*|Page Expired|The POST data is too large\.|Bad Request\.?)$",
).expect("the framework error pattern is valid")
});

pub(crate) fn asks_for_json(request: &Request) -> bool {
    request.extension::<ClientAskedForJson>().map_or_else(
        || {
            request.wants_json()
                || (request.ajax()
                    && request.header("x-inertia").is_none()
                    && request
                        .acceptable_types()
                        .first()
                        .is_none_or(|kind| kind == "*/*" || kind == "*"))
        },
        |asked| asked.0,
    )
}

fn api_path(path: &str) -> bool {
    let path = path.trim_matches('/');
    path == "api" || path.starts_with("api/")
}

#[derive(Default)]
pub struct ApiExceptionRenderer;

impl ApiExceptionRenderer {
    pub fn configure(errors: &mut Errors) {
        errors.respond(|mut response, error, request| {
            let matched_route = request
                .current_route()
                .is_some_and(|route| !route.uri().ends_with("/{fallback}"));
            let page = request.extension::<PageNavigation>().is_some();
            let status = response.status();
            let is_early_framework_error = matches!(status.as_u16(), 404 | 405)
                || (status.as_u16() == 413
                    && laravel::errors::public_message(error) == "The POST data is too large.");
            if Self::is_api_request(request)
                && status.as_u16() >= 400
                && request.extension::<ClientAskedForJson>().is_none()
                && (!is_json_response(&response) || is_early_framework_error)
            {
                let message = laravel::errors::public_message(error);
                let data = Self::envelope(
                    json!({"message": message}),
                    status,
                    request.method(),
                    matched_route,
                    retry_after(&response),
                );
                return response.with_body(Json(data));
            }
            response.extensions_mut().insert(FrameworkError {
                matched_route,
                page,
            });
            response
        });
    }

    pub fn is_api_request(request: &Request) -> bool {
        api_path(request.path()) && request.extension::<PageNavigation>().is_none()
    }

    pub fn renders_json(request: &Request) -> bool {
        asks_for_json(request) || Self::is_api_request(request)
    }

    pub fn envelope(
        mut data: Value,
        status: StatusCode,
        method: &Method,
        matched_route: bool,
        retry_after: Option<&str>,
    ) -> Value {
        let Value::Object(ref mut fields) = data else {
            return data;
        };
        if fields.contains_key("status") {
            return data;
        }
        let message = fields
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let message = if message.is_empty() || FRAMEWORK_DEFAULT.is_match(message) {
            status_message(status, method, matched_route, retry_after)
        } else {
            message.to_owned()
        };
        fields.insert("status".into(), "error".into());
        fields.insert("message".into(), message.into());
        data
    }
}

impl Middleware for ApiExceptionRenderer {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        if !api_path(request.path()) {
            return Ok(next.run(request).await);
        }
        let asks = asks_for_json(&request);
        request.extensions_mut().insert(ClientAskedForJson(asks));
        if !asks {
            request
                .headers_mut()
                .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        }
        let method = request.method().clone();
        let mut response = next.run(request).await;
        let status = response.status();
        if status.as_u16() < 400 {
            return Ok(response);
        }

        let framework = response.extensions().get::<FrameworkError>().copied();
        let content_type = response.headers().get(header::CONTENT_TYPE);
        let is_json = is_json_response(&response);
        let is_router_error = content_type.is_none() && matches!(status.as_u16(), 404 | 405);
        if framework.is_none() && !is_router_error {
            return Ok(response);
        }
        let page = framework.is_some_and(|error| error.page)
            || response.extensions().get::<PageNavigation>().is_some();
        if page && !is_json {
            return Ok(response);
        }

        let data = if is_json {
            let body = to_bytes(std::mem::take(response.body_mut()), usize::MAX)
                .await
                .map_err(laravel::Error::from)?;
            match serde_json::from_slice::<Value>(&body) {
                Ok(data) => {
                    *response.body_mut() = Body::from(body);
                    data
                }
                Err(_) => {
                    *response.body_mut() = Body::from(body);
                    return Ok(response);
                }
            }
        } else {
            json!({})
        };
        if page {
            let message = data
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_else(|| status.canonical_reason().unwrap_or_default());
            let page = navigation_error_page(
                status.canonical_reason().unwrap_or_default(),
                message,
                status.as_u16(),
            );
            return Ok(response.with_body(page));
        }
        if !data.is_object() || data.get("status").is_some() {
            return Ok(response);
        }
        let body = Self::envelope(
            data,
            status,
            &method,
            framework.is_some_and(|error| error.matched_route),
            retry_after(&response),
        );
        Ok(response.with_body(Json(body)))
    }
}

fn is_json_response(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(';').next() == Some("application/json"))
}

fn retry_after(response: &Response) -> Option<&str> {
    response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
}

pub(crate) fn status_message(
    status: StatusCode,
    method: &Method,
    matched_route: bool,
    retry_after: Option<&str>,
) -> String {
    match status.as_u16() {
        429 => {
            let seconds = retry_after
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|seconds| seconds.is_finite())
                .unwrap_or_default() as u64;
            if seconds >= 60 {
                return format!(
                    "Terlalu sering mencoba. Coba lagi dalam {} menit.",
                    seconds.div_ceil(60)
                );
            }
            if seconds > 0 {
                return format!("Terlalu sering mencoba. Coba lagi dalam {seconds} detik.");
            }
            "Terlalu sering mencoba. Tunggu sebentar lalu coba lagi."
        }
        419 => "Halaman sudah kedaluwarsa. Muat ulang halaman lalu coba lagi.",
        401 => "Sesi kampus sudah berakhir. Silakan masuk lagi.",
        403 => "Kamu tidak punya akses ke data ini.",
        404 if matched_route => "Data yang diminta tidak ditemukan.",
        404 => "Endpoint tidak ditemukan.",
        405 => return format!("Metode {method} tidak didukung endpoint ini."),
        413 => "Ukuran data yang dikirim melebihi batas server.",
        500..=599 => "Server sedang bermasalah. Coba lagi sebentar lagi.",
        _ => "Permintaan tidak bisa diproses. Coba lagi sebentar lagi.",
    }
    .to_owned()
}

pub(crate) fn navigation_error_page(heading: &str, message: &str, status: u16) -> Response {
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#039;")
    }
    let heading = escape(heading);
    let message = escape(message);
    let html = format!(
        concat!(
            "<!doctype html><html lang=\"id\"><head><meta charset=\"utf-8\">",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">",
            "<meta name=\"robots\" content=\"noindex\"><title>{0} — WeCIC</title>",
            "<style>body{{margin:0;font-family:system-ui,-apple-system,\"Segoe UI\",sans-serif;background:#f8fafc;color:#0f172a}}",
            "main{{max-width:28rem;margin:15vh auto;padding:0 16px}}h1{{font-size:1.25rem;margin:0 0 .5rem}}",
            "p{{line-height:1.5;color:#475569}}a{{color:#1d4ed8;font-weight:600}}",
            "@media (prefers-color-scheme:dark){{body{{background:#0f172a;color:#f1f5f9}}p{{color:#cbd5e1}}a{{color:#93c5fd}}}}</style>",
            "</head><body><main><h1>{0}</h1><p>{1}</p>",
            "<p><a href=\"/dashboard\">Kembali ke WeCIC</a></p></main></body></html>",
        ),
        heading, message
    );
    Response::new(html)
        .with_status(status)
        .with_header(header::CONTENT_TYPE, "text/html; charset=UTF-8")
        .with_header(header::CACHE_CONTROL, "no-store")
}

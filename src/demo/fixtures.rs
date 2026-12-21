use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use jiff::ToSpan;
use laravel::axum::http::Response as HttpResponse;
use percent_encoding::percent_decode_str;
use regex::Regex;
use reqwest::{Method, Request, Response, ResponseBuilderExt, Url, header};

use crate::config::portal::PortalConfig;
use crate::portal::{PortalError, PortalUrlGuard};

pub(super) const DEMO_NIM: &str = "20990000001";
const DIRECTORY: &str = "tests/fixtures/portal";
const ASSIGNMENT_CACHE_PREFIX: &str = "portal-demo:assignment-uploaded:";
type Query = BTreeMap<String, String>;

fn directory() -> PathBuf {
    laravel::config().app.base_path.join(DIRECTORY)
}

pub(super) async fn respond(
    config: &PortalConfig,
    guard: &PortalUrlGuard,
    request: &Request,
) -> Result<Response, PortalError> {
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && request.url().query().is_none_or(str::is_empty)
        && guard.campus_file_url(request.url().as_str()).is_some()
    {
        return campus_file(request);
    }

    let query = query_of(request.url());
    let endpoint = endpoint_for(config, request, &query).ok_or(PortalError::Connection)?;
    let fixture = fixture_for(endpoint, &query).ok_or(PortalError::Connection)?;
    let html = std::fs::read_to_string(fixture).map_err(|_| PortalError::Connection)?;
    let html = match endpoint {
        "assignment_submit" => {
            remember_assignment(request).await?;
            html
        }
        "assignment_delete" => {
            if let Some(key) = assignment_key(&query, ["id", "idx", "pertemuan"]) {
                laravel::cache::forget(&key)
                    .await
                    .map_err(|_| PortalError::Connection)?;
            }
            html
        }
        "assignment_form" => with_assignment(html, &query).await?,
        _ => html,
    };
    build_response(request, "text/html; charset=UTF-8", html.into_bytes(), None)
}

fn query_of(url: &Url) -> Query {
    url.query_pairs().into_owned().collect()
}

fn endpoint_for<'a>(config: &'a PortalConfig, request: &Request, query: &Query) -> Option<&'a str> {
    let method = if request.method() == Method::HEAD {
        Method::GET
    } else {
        request.method().clone()
    };
    let target = request.url();
    config
        .endpoints
        .iter()
        .filter(|(_, endpoint)| endpoint.method == method.as_str())
        .filter_map(|(name, endpoint)| {
            let url = Url::parse(&endpoint.url).ok()?;
            (url.origin() == target.origin()
                && url.path().trim_end_matches('/') == target.path().trim_end_matches('/')
                && endpoint
                    .default_query
                    .iter()
                    .all(|(key, value)| query.get(key) == Some(value)))
            .then_some((name.as_str(), endpoint.default_query.len()))
        })
        .max_by(|(left, left_count), (right, right_count)| {
            left_count.cmp(right_count).then_with(|| right.cmp(left))
        })
        .map(|(name, _)| name)
}

fn fixture_for(endpoint: &str, query: &Query) -> Option<PathBuf> {
    let later_page = || {
        query
            .get("page")
            .and_then(|page| page.parse::<i64>().ok())
            .is_some_and(|page| page > 1)
    };
    let name = match endpoint {
        "dashboard" => "student_dashboard_raw.html",
        "profile" => "profile.html",
        "student_course" => "student_course_raw.html",
        "student_finance" => "student_finance_bills_raw.html",
        "sipandai_dashboard" => "sipandai_dashboard.html",
        "course_materials" => "sipandai_course_detail.html",
        "exam_list" => "demo/exam_list.html",
        "password_form" => "demo/password_form.html",
        "password_submit" => "demo/password_success.html",
        "qr_attendance_page" => "demo/attendance_qr_page.html",
        "attendance_submit" | "attendance_qr_submit" => "demo/attendance_success.html",
        "assignment_submit" => "demo/assignment_upload_success.html",
        "assignment_delete" => "demo/assignment_delete_success.html",
        "exam_submit" => "demo/exam_upload_success.html",
        "student_credit" => "student_credit_raw.html",
        "student_advising" => "student_advising_raw.html",
        "student_krs_detail" => "student_krs_detail_raw.html",
        "student_skkm" => "student_skkm_filled.html",
        "student_simasita" => "student_simasita_raw.html",
        "student_skripsi" => "student_skripsi_raw.html",
        "student_ebook" => "student_ebook_raw.html",
        "sipandai_score" => "sipandai_score_raw.html",
        "student_announcement" if later_page() => "student_announcement_page2_raw.html",
        "student_announcement" => "student_announcement_page1_raw.html",
        "student_repository" if later_page() => "student_repository_last_raw.html",
        "student_repository" => "student_repository_page1_raw.html",
        "discussion" => {
            return fixture_by_id(query, &["real/meeting_{id}_{courses_id}.html"], "meeting_");
        }
        "assignment_form" => {
            return fixture_by_id(
                query,
                &["real/assignment_form_{id}_{courses_id}_{pertemuan}.html"],
                "assignment_form_",
            );
        }
        "exam_upload_form" => {
            return fixture_by_id(
                query,
                &["demo/exam_detail_{id}.html", "real/exam_detail_{id}.html"],
                "exam_detail_",
            );
        }
        _ => return None,
    };
    Some(directory().join(name))
}

fn fixture_by_id(query: &Query, templates: &[&str], prefix: &str) -> Option<PathBuf> {
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([a-z_]+)\}").unwrap());

    for template in templates {
        let name = PLACEHOLDER.replace_all(template, |capture: &regex::Captures<'_>| {
            query
                .get(&capture[1])
                .filter(|value| {
                    !value.is_empty()
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                })
                .map_or_else(|| "\0".to_owned(), Clone::clone)
        });
        if !name.contains('\0') {
            let path = directory().join(name.as_ref());
            if path.is_file() {
                return Some(path);
            }
        }
    }
    std::fs::read_dir(directory().join("real"))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(".html"))
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .min()
}

fn assignment_key(query: &Query, fields: [&str; 3]) -> Option<String> {
    let parts = fields.map(|field| query.get(field).map(String::as_str).unwrap_or(""));
    parts
        .iter()
        .all(|part| {
            (1..=10).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
        })
        .then(|| format!("{ASSIGNMENT_CACHE_PREFIX}{}", parts.join(":")))
}

async fn remember_assignment(request: &Request) -> Result<(), PortalError> {
    static MULTIPART_FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"name="data\[(courses_id|id|pertemuan)\]"\r?\n(?:[^\r\n]+\r?\n)*\r?\n([^\r\n]*)"#,
        )
        .unwrap()
    });
    let mut meeting = request
        .headers()
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .and_then(|referer| request.url().join(referer).ok())
        .map_or_else(Query::new, |url| query_of(&url));
    if let Some(body) = request.body().and_then(reqwest::Body::as_bytes) {
        for capture in MULTIPART_FIELD.captures_iter(&String::from_utf8_lossy(body)) {
            meeting
                .entry(capture[1].to_owned())
                .or_insert_with(|| capture[2].trim().to_owned());
        }
    }
    if let Some(key) = assignment_key(&meeting, ["courses_id", "id", "pertemuan"]) {
        laravel::cache::put(&key, true, 86_400.seconds())
            .await
            .map_err(|_| PortalError::Connection)?;
    }
    Ok(())
}

async fn with_assignment(mut html: String, query: &Query) -> Result<String, PortalError> {
    let Some(key) = assignment_key(query, ["courses_id", "id", "pertemuan"]) else {
        return Ok(html);
    };
    if laravel::cache::get::<bool>(&key)
        .await
        .map_err(|_| PortalError::Connection)?
        != Some(true)
    {
        return Ok(html);
    }
    let (course, id, meeting) = (&query["courses_id"], &query["id"], &query["pertemuan"]);
    let link = format!(
        r#"<p><a href="../files/tugasmhs/{course}-{meeting}-{DEMO_NIM}-demo.pdf" target="_blank">Open File</a> | <a href="?mod=sipandai&amp;act=jobdel&amp;id={course}&amp;idx={id}&amp;pertemuan={meeting}">Hapus</a></p>"#
    );
    let index = html.find("</body>").unwrap_or(html.len());
    html.insert_str(index, &link);
    Ok(html)
}

fn campus_file(request: &Request) -> Result<Response, PortalError> {
    let filename = request.url().path().rsplit('/').next().unwrap_or_default();
    let filename = percent_decode_str(filename).decode_utf8_lossy();
    let extension = filename
        .rsplit_once('.')
        .map_or("", |(_, extension)| extension)
        .to_ascii_lowercase();
    let content_type = match extension.as_str() {
        "pdf" => "application/pdf",
        "gif" => "image/gif",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "zip" => "application/zip",
        "rar" => "application/vnd.rar",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    };
    let body = match extension.as_str() {
        "gif" => STANDARD
            .decode("R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==")
            .expect("demo GIF is valid base64"),
        "pdf" => sample_pdf(&filename),
        _ => format!("Contoh berkas WeCIC (mode demo): {filename}\n").into_bytes(),
    };
    let filename = filename.replace(['"', '\\'], "");
    build_response(
        request,
        content_type,
        body,
        Some(format!("attachment; filename=\"{filename}\"")),
    )
}

fn build_response(
    request: &Request,
    content_type: &str,
    body: Vec<u8>,
    disposition: Option<String>,
) -> Result<Response, PortalError> {
    let mut response = HttpResponse::builder()
        .url(request.url().clone())
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body.len());
    if let Some(disposition) = disposition {
        response = response.header(header::CONTENT_DISPOSITION, disposition);
    }
    response
        .body(if request.method() == Method::HEAD {
            Vec::new()
        } else {
            body
        })
        .map(Response::from)
        .map_err(|_| PortalError::Connection)
}

fn sample_pdf(filename: &str) -> Vec<u8> {
    let filename: String = filename
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || " ._-".contains(*character))
        .collect();
    let stream =
        format!("BT /F1 12 Tf 72 720 Td (Contoh materi WeCIC (mode demo) - {filename}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        &format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        pdf,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    )
    .unwrap();
    pdf.into_bytes()
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use laravel::config::Section;
use laravel::console::{Console, clap, command};
use laravel::http::client::reqwest::Url;
use scraper::{Html, Selector};

use crate::config::portal::{PortalConfig, PortalEndpointConfig};
use crate::portal::{
    PortalClient, PortalConnection, PortalResponseRecorder, PortalSessionManager, RecordingContext,
};

const README_START: &str = "<!-- captures:start -->";
const README_END: &str = "<!-- captures:end -->";
const README_HEADER: &str =
    "# Captured Portal Fixtures\n\nSanitized read-only portal HTML captures.\n";

/// Parsed `--meeting=meeting_id:courses_id[:pertemuan]` option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingSpec {
    pub meeting_id: String,
    pub courses_id: String,
    pub pertemuan: Option<String>,
}

/// Captures sanitized read-only portal HTML fixtures for test suites
/// (`portal:capture-fixtures`).
///
/// Mirrors `App\Console\Commands\CapturePortalFixturesCommand`.
#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:capture-fixtures",
    about = "Capture sanitized read-only portal HTML fixtures from an active session"
)]
pub struct CapturePortalFixturesCommand {
    /// Active portal session token.
    #[arg(long)]
    pub session: Option<String>,

    /// Meeting specification: meeting_id:courses_id or meeting_id:courses_id:pertemuan.
    #[arg(long = "meeting")]
    pub meetings: Vec<String>,

    /// Exam ID to capture (digits only).
    #[arg(long = "exam")]
    pub exams: Vec<String>,

    /// Output directory (defaults to tests/fixtures/portal/real).
    #[arg(long)]
    pub output: Option<String>,
}

impl CapturePortalFixturesCommand {
    pub fn parse_meetings(raw: &[String]) -> Result<Vec<MeetingSpec>, String> {
        let mut parsed = Vec::with_capacity(raw.len());
        for option in raw {
            let trimmed = option.trim();
            let parts: Vec<&str> = trimmed.split(':').collect();
            if parts.len() < 2
                || parts.len() > 3
                || parts
                    .iter()
                    .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
            {
                return Err(format!(
                    "--meeting={option} is not meeting_id:courses_id or meeting_id:courses_id:pertemuan (digits only)."
                ));
            }

            parsed.push(MeetingSpec {
                meeting_id: parts[0].parse::<u64>().unwrap_or(0).to_string(),
                courses_id: parts[1].parse::<u64>().unwrap_or(0).to_string(),
                pertemuan: parts
                    .get(2)
                    .map(|p| p.parse::<u64>().unwrap_or(0).to_string()),
            });
        }
        Ok(parsed)
    }

    pub fn parse_exams(raw: &[String]) -> Result<Vec<String>, String> {
        let mut seen = BTreeSet::new();
        let mut parsed = Vec::new();
        for option in raw {
            let trimmed = option.trim();
            if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!("--exam={option} is not an exam id (digits only)."));
            }
            let normalized = trimmed.parse::<u64>().unwrap_or(0).to_string();
            if seen.insert(normalized.clone()) {
                parsed.push(normalized);
            }
        }
        Ok(parsed)
    }

    /// Extracts the `pertemuan` query parameter from an assignment upload link
    /// (`act=send&id={meeting_id}&pertemuan=N`).
    #[must_use]
    pub fn assignment_meeting_number(html: &str, meeting_id: &str) -> Option<String> {
        let document = Html::parse_document(html);
        let selector = Selector::parse("a[href]").ok()?;
        for element in document.select(&selector) {
            let Some(href) = element.value().attr("href") else {
                continue;
            };
            let query = href.split_once('?').map_or("", |(_, q)| q);
            let mut act = None;
            let mut id = None;
            let mut pertemuan = None;
            for pair in query.split('&') {
                let Some((k, v)) = pair.split_once('=') else {
                    continue;
                };
                match k {
                    "act" => act = Some(v),
                    "id" => id = Some(v),
                    "pertemuan" => pertemuan = Some(v),
                    _ => {}
                }
            }
            if act == Some("send")
                && id == Some(meeting_id)
                && let Some(num) = pertemuan
                && !num.is_empty()
                && num.chars().all(|c| c.is_ascii_digit())
            {
                return Some(num.parse::<u64>().unwrap_or(0).to_string());
            }
        }
        None
    }

    /// Updates or creates the capture table inside `<output_dir>/README.md`.
    pub fn write_readme(
        output_dir: &Path,
        captured: &BTreeMap<String, (String, String)>,
    ) -> std::io::Result<()> {
        if captured.is_empty() {
            return Ok(());
        }

        let readme_path = output_dir.join("README.md");
        let existing = if readme_path.exists() {
            fs::read_to_string(&readme_path)?
        } else {
            README_HEADER.to_owned()
        };

        let mut rows: BTreeMap<String, (String, String)> = BTreeMap::new();
        let (before, after) = match (existing.find(README_START), existing.find(README_END)) {
            (Some(start), Some(end)) if end >= start => {
                let section = &existing[start..end];
                for line in section.lines() {
                    let trimmed = line.trim();
                    if !trimmed.starts_with("| `") {
                        continue;
                    }
                    let cols: Vec<&str> = trimmed.split('|').map(str::trim).collect();
                    if cols.len() >= 4 {
                        let file = cols[1].trim_matches('`').to_owned();
                        rows.insert(file, (cols[2].to_owned(), cols[3].to_owned()));
                    }
                }
                (
                    existing[..start].to_owned(),
                    existing[end + README_END.len()..].to_owned(),
                )
            }
            _ => (format!("{}\n\n", existing.trim_end()), "\n".to_owned()),
        };

        for (file, meta) in captured {
            rows.insert(file.clone(), meta.clone());
        }

        let mut table = vec![
            "| File | What it is | Captured at |".to_owned(),
            "| --- | --- | --- |".to_owned(),
        ];
        for (file, (description, captured_at)) in rows {
            table.push(format!("| `{file}` | {description} | {captured_at} |"));
        }

        let body = format!(
            "{before}{README_START}\n{}\n{README_END}{after}",
            table.join("\n")
        );
        fs::write(readme_path, body)
    }
}

/// Builds a request URL for a configured portal endpoint by merging its
/// existing query parameters, configured `default_params`, and call-specific
/// parameters without producing duplicate `?` delimiters.
pub fn build_endpoint_url(
    endpoint: &PortalEndpointConfig,
    extra_params: &[(&str, &str)],
) -> Result<Url, String> {
    let mut url = Url::parse(&endpoint.url).map_err(|err| format!("invalid url: {err}"))?;
    let mut pairs: BTreeMap<String, String> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    for (key, value) in &endpoint.default_query {
        pairs.entry(key.clone()).or_insert_with(|| value.clone());
    }
    for (key, value) in extra_params {
        pairs.insert((*key).to_owned(), (*value).to_owned());
    }
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        for (key, value) in &pairs {
            query.append_pair(key, value);
        }
    }
    Ok(url)
}

async fn fetch_html(connection: &PortalConnection, url: Url) -> Result<String, String> {
    let response = connection.get(url).await.map_err(|err| err.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("portal returned HTTP {status}"));
    }
    let html = response.text().await.map_err(|err| err.to_string())?;
    crate::extractors::ensure_not_login(&html)
        .map_err(|_| "portal returned login page (session expired)".to_owned())?;
    Ok(html)
}

#[command]
impl CapturePortalFixturesCommand {
    async fn handle(
        self,
        console: &mut Console,
        app_config: Section<laravel::config::app::App>,
        config: Section<PortalConfig>,
    ) -> laravel::Result<u8> {
        if app_config.env.as_str().eq_ignore_ascii_case("production")
            || std::env::var("APP_ENV").is_ok_and(|env| env.eq_ignore_ascii_case("production"))
        {
            console.error("portal:capture-fixtures may not run in production.");
            return Ok(1);
        }

        let Some(token) = self
            .session
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            console.error("Pass --session=<token> for an active portal session.");
            return Ok(1);
        };

        let meetings = match Self::parse_meetings(&self.meetings) {
            Ok(meetings) => meetings,
            Err(err) => {
                console.error(err);
                return Ok(1);
            }
        };

        let exams = match Self::parse_exams(&self.exams) {
            Ok(exams) => exams,
            Err(err) => {
                console.error(err);
                return Ok(1);
            }
        };

        let client = PortalClient::new((*config).clone())?;
        let manager = PortalSessionManager::new(client);

        let Some(session) = manager.get_session(token).await? else {
            console.error("Session not found or expired.");
            return Ok(1);
        };
        if !session.is_active || session.is_offline {
            console.error("Session is not an active online portal session.");
            return Ok(1);
        }

        let Some(connection) = manager.connection(token).await? else {
            console.error("Session has no usable portal cookies.");
            return Ok(1);
        };

        let context = RecordingContext::from_session(token, &session, &connection, manager).await;
        let output_dir = self
            .output
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("tests/fixtures/portal/real"));
        fs::create_dir_all(&output_dir)?;

        let mut captured: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut failures = 0usize;

        for meeting in &meetings {
            let Some(endpoint) = config.endpoints.get("discussion") else {
                failures += 1;
                continue;
            };
            if !endpoint.method.eq_ignore_ascii_case("GET") {
                console.error("discussion endpoint must be GET.");
                return Ok(1);
            }
            let url = match build_endpoint_url(
                endpoint,
                &[
                    ("act", "discuss"),
                    ("id", &meeting.meeting_id),
                    ("courses_id", &meeting.courses_id),
                ],
            ) {
                Ok(url) => url,
                Err(err) => {
                    failures += 1;
                    console.warn(format!("Could not build URL for discussion: {err}"));
                    continue;
                }
            };
            let file = format!("meeting_{}_{}.html", meeting.meeting_id, meeting.courses_id);
            let desc = format!(
                "Meeting page (act=discuss), meeting {} of course {}",
                meeting.meeting_id, meeting.courses_id
            );

            let meeting_html = match fetch_html(&connection, url).await {
                Ok(html) => {
                    if let Some(sanitized) = PortalResponseRecorder::sanitize(&html, &context) {
                        fs::write(output_dir.join(&file), sanitized)?;
                        captured.insert(file.clone(), (desc, laravel::now().to_string()));
                        console.line(format!("Saved {file}"));
                    } else {
                        failures += 1;
                        console.warn(format!("Could not sanitize {file}, skipped."));
                    }
                    Some(html)
                }
                Err(err) => {
                    failures += 1;
                    console.warn(format!("Could not fetch {file}: {err}"));
                    None
                }
            };

            let pertemuan = meeting.pertemuan.clone().or_else(|| {
                meeting_html
                    .as_deref()
                    .and_then(|html| Self::assignment_meeting_number(html, &meeting.meeting_id))
            });
            if let Some(pertemuan) = pertemuan
                && let Some(form_ep) = config.endpoints.get("assignment_form")
            {
                let form_file = format!(
                    "assignment_form_{}_{}_{}.html",
                    meeting.meeting_id, meeting.courses_id, pertemuan
                );
                let form_desc = format!(
                    "Assignment upload page (act=send), meeting {} of course {}, pertemuan {}",
                    meeting.meeting_id, meeting.courses_id, pertemuan
                );
                if let Ok(form_url) = build_endpoint_url(
                    form_ep,
                    &[
                        ("act", "send"),
                        ("courses_id", &meeting.courses_id),
                        ("id", &meeting.meeting_id),
                        ("pertemuan", &pertemuan),
                    ],
                ) && let Ok(html) = fetch_html(&connection, form_url).await
                    && let Some(sanitized) = PortalResponseRecorder::sanitize(&html, &context)
                {
                    fs::write(output_dir.join(&form_file), sanitized)?;
                    captured.insert(form_file.clone(), (form_desc, laravel::now().to_string()));
                    console.line(format!("Saved {form_file}"));
                } else {
                    failures += 1;
                }
            }
        }

        if let Some(exam_list_ep) = config.endpoints.get("exam_list") {
            match build_endpoint_url(exam_list_ep, &[("act", "ujian")]) {
                Ok(url) => match fetch_html(&connection, url).await {
                    Ok(html) => {
                        if let Some(sanitized) = PortalResponseRecorder::sanitize(&html, &context) {
                            fs::write(output_dir.join("exam_list.html"), sanitized)?;
                            captured.insert(
                                "exam_list.html".to_owned(),
                                (
                                    "Exam list (act=ujian)".to_owned(),
                                    laravel::now().to_string(),
                                ),
                            );
                            console.line("Saved exam_list.html");
                        } else {
                            failures += 1;
                        }
                    }
                    Err(err) => {
                        failures += 1;
                        console.warn(format!("Could not fetch exam_list.html: {err}"));
                    }
                },
                Err(err) => {
                    failures += 1;
                    console.warn(format!("Could not build URL for exam_list.html: {err}"));
                }
            }
        }

        for exam_id in &exams {
            if let Some(ep) = config.endpoints.get("exam_upload_form") {
                let file = format!("exam_detail_{exam_id}.html");
                let desc = format!("Exam detail and upload page (act=sendujian), exam {exam_id}");
                if let Ok(url) =
                    build_endpoint_url(ep, &[("act", "sendujian"), ("id", exam_id.as_str())])
                    && let Ok(html) = fetch_html(&connection, url).await
                    && let Some(sanitized) = PortalResponseRecorder::sanitize(&html, &context)
                {
                    fs::write(output_dir.join(&file), sanitized)?;
                    captured.insert(file.clone(), (desc, laravel::now().to_string()));
                    console.line(format!("Saved {file}"));
                } else {
                    failures += 1;
                }
            }
        }

        Self::write_readme(&output_dir, &captured)?;

        console.info(format!(
            "Captured {} fixture(s) with {failures} failure(s).",
            captured.len()
        ));
        Ok(if failures > 0 { 1 } else { 0 })
    }
}

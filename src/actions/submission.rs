use super::OperationStage;
use crate::config::portal::PortalConfig;
use crate::portal::{PortalClient, PortalConnection, PortalError, PortalSessionManager};
use reqwest::multipart::{Form, Part};
use reqwest::{Response, Url};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::time::Duration;

pub type Fields = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct AssignmentTarget {
    pub course_id: u64,
    pub discussion_id: u64,
    pub meeting_number: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct AttendanceTarget {
    pub course_id: u64,
    pub module_id: u64,
    pub meeting_number: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttendanceOutcome {
    Marked,
    AlreadyMarked,
    InvalidCode,
    Expired,
    Failed,
}

impl AttendanceOutcome {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Marked | Self::AlreadyMarked)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadOutcome {
    Uploaded,
    AlreadyUploaded,
    DeadlinePassed,
    Failed,
    NotUploaded,
    Unverified,
}

#[derive(Clone)]
pub struct SipandaiSubmissionService {
    client: PortalClient,
    sessions: PortalSessionManager,
    upload_timeout: Duration,
}

impl SipandaiSubmissionService {
    pub fn new(client: PortalClient, config: &PortalConfig) -> Self {
        Self {
            sessions: PortalSessionManager::new(client.clone()),
            client,
            upload_timeout: Duration::from_secs(config.actions.upload_request_timeout.max(1)),
        }
    }

    pub(crate) fn upload_window(&self) -> Duration {
        self.client
            .request_chain_timeout(true, Some(self.upload_timeout))
            .saturating_add(
                self.client
                    .request_chain_timeout(false, None)
                    .saturating_mul(2),
            )
    }

    pub(super) fn attendance_window(&self) -> Duration {
        self.client
            .request_chain_timeout(true, None)
            .saturating_mul(2)
    }

    async fn connection(&self, token: &str) -> Result<PortalConnection, PortalError> {
        self.sessions
            .connection(token)
            .await?
            .ok_or(PortalError::SessionExpired)
    }

    fn url(&self, name: &str, params: &[(&str, &str)]) -> Result<Url, PortalError> {
        self.client
            .endpoint_with_params(name, params)
            .map(|(_, url)| url)
    }

    pub async fn submit_attendance(
        &self,
        token: &str,
        target: AttendanceTarget,
        mut fields: Fields,
    ) -> Result<AttendanceOutcome, PortalError> {
        let connection = self.connection(token).await?;
        let course = target.course_id.to_string();
        let module = target.module_id.to_string();
        let meeting = target.meeting_number.map(|number| number.to_string());
        let mut referer_params = vec![("course_id", course.as_str()), ("id", module.as_str())];
        if let Some(meeting) = &meeting {
            referer_params.push(("pertemuan", meeting));
            default_field(&mut fields, "pertemuan", meeting);
        }
        default_field(&mut fields, "cmd", "Simpan");
        let referer = self.url("qr_attendance_page", &referer_params)?;
        let qr_url = self.url(
            "attendance_qr_submit",
            &[("id", &module), ("courses_id", &course)],
        )?;
        let mut qr_fields = fields.clone();
        let code = fields
            .get("kode")
            .or_else(|| fields.get("qrcode"))
            .cloned()
            .unwrap_or_default();
        qr_fields.insert("qrcode".into(), code);
        let result = attendance_status(
            &html(connection.post_form(qr_url, &referer, &qr_fields).await?).await?,
        );
        if result.is_success() {
            return Ok(result);
        }
        let legacy_url = self.url(
            "attendance_submit",
            &[("modulesid", &module), ("courseid", &course)],
        )?;
        Ok(attendance_status(
            &html(connection.post_form(legacy_url, &referer, &fields).await?).await?,
        ))
    }

    pub async fn submit_assignment(
        &self,
        token: &str,
        target: AssignmentTarget,
        attachment: Attachment,
        mut fields: Fields,
        mut progress: impl AsyncFnMut(OperationStage),
    ) -> Result<UploadOutcome, PortalError> {
        let connection = self.connection(token).await?;
        progress(OperationStage::FileReceived).await;
        let course = target.course_id.to_string();
        let discussion = target.discussion_id.to_string();
        let meeting = target.meeting_number.to_string();
        let params = [
            ("courses_id", course.as_str()),
            ("id", &discussion),
            ("pertemuan", &meeting),
        ];
        let page = self.url("assignment_form", &params)?;
        let submit = self.url("assignment_submit", &params)?;
        let note = fields
            .remove("data[name]")
            .or_else(|| fields.get("keterangan").cloned())
            .unwrap_or_default();
        let command = fields
            .remove("cmd")
            .filter(|value| !value.trim().is_empty())
            .map_or_else(|| "Upload".into(), |value| value.trim().to_owned());
        fields.extend([
            ("data[courses_id]".into(), course),
            ("data[id]".into(), discussion),
            ("data[pertemuan]".into(), meeting.clone()),
            ("pertemuan".into(), meeting),
            ("data[name]".into(), note),
            ("cmd".into(), command),
        ]);
        let form = multipart(fields, "data[tugas]", attachment)?;
        let (status, missing_reply) = self
            .upload(&connection, submit, &page, form, &mut progress)
            .await?;
        if !matches!(status, UploadOutcome::Uploaded | UploadOutcome::Unverified) {
            return Ok(status);
        }
        let verified = read_page(&connection, &page)
            .await
            .ok()
            .map(|body| assignment_state(&body, &page, target));
        let outcome = match (status, verified) {
            (_, Some(UploadOutcome::Uploaded)) => UploadOutcome::Uploaded,
            (UploadOutcome::Uploaded, Some(UploadOutcome::NotUploaded)) => {
                UploadOutcome::Unverified
            }
            (UploadOutcome::Unverified, Some(UploadOutcome::NotUploaded)) if !missing_reply => {
                UploadOutcome::NotUploaded
            }
            (status, _) => status,
        };
        if outcome == UploadOutcome::Uploaded {
            progress(OperationStage::SubmissionSaved).await;
        }
        Ok(outcome)
    }

    pub async fn submit_exam(
        &self,
        token: &str,
        exam_id: u64,
        attachment: Attachment,
        mut fields: Fields,
        mut progress: impl AsyncFnMut(OperationStage),
    ) -> Result<UploadOutcome, PortalError> {
        let connection = self.connection(token).await?;
        progress(OperationStage::FileReceived).await;
        let id = exam_id.to_string();
        let page = self.url("exam_upload_form", &[("id", &id)])?;
        let submit = self.url("exam_submit", &[])?;
        fields.remove("id");
        fields.insert("data[id]".into(), id);
        fields.insert("cmd".into(), "Upload".into());
        for key in ["data[tipe]", "data[kelas]", "data[name]"] {
            fields.entry(key.into()).or_default();
        }
        let kind = exam_type(&fields["data[tipe]"]);
        let form = multipart(fields, "file", attachment)?;
        let baseline = match read_page(&connection, &page).await {
            Ok(body) => Some(exam_records(&body, &page, kind)),
            Err(PortalError::SessionExpired) => return Err(PortalError::SessionExpired),
            Err(_) => None,
        };
        let (mut outcome, missing_reply) = self
            .upload(&connection, submit, &page, form, &mut progress)
            .await?;
        if outcome == UploadOutcome::Unverified
            && let Ok(body) = read_page(&connection, &page).await
            && let Some(baseline) = baseline
        {
            if exam_records(&body, &page, kind)
                .difference(&baseline)
                .next()
                .is_some()
            {
                outcome = UploadOutcome::Uploaded;
            } else if !missing_reply && has_upload_form(&Html::parse_document(&body)) {
                outcome = UploadOutcome::NotUploaded;
            }
        }
        if outcome == UploadOutcome::Uploaded {
            progress(OperationStage::SubmissionSaved).await;
        }
        Ok(outcome)
    }

    async fn upload(
        &self,
        connection: &PortalConnection,
        submit: Url,
        page: &Url,
        form: Form,
        progress: &mut impl AsyncFnMut(OperationStage),
    ) -> Result<(UploadOutcome, bool), PortalError> {
        progress(OperationStage::PortalUploading).await;
        let reply = match connection
            .post_multipart(submit, page, form, self.upload_timeout)
            .await
        {
            Ok(response) => html(response).await,
            Err(error) => Err(error),
        };
        match reply {
            Ok(body) => {
                progress(OperationStage::ValidationSucceeded).await;
                Ok((upload_status(&body), false))
            }
            Err(
                PortalError::Connection | PortalError::InvalidResponse | PortalError::InvalidUrl,
            ) => Ok((UploadOutcome::Unverified, true)),
            Err(error) => Err(error),
        }
    }
}

fn default_field(fields: &mut Fields, key: &str, value: &str) {
    let field = fields.entry(key.into()).or_default();
    if field.is_empty() {
        *field = value.into();
    }
}

fn multipart(mut fields: Fields, key: &str, attachment: Attachment) -> Result<Form, PortalError> {
    fields.remove(key);
    let mime = if attachment.mime_type.is_empty() {
        "application/octet-stream"
    } else {
        &attachment.mime_type
    };
    let file = Part::bytes(attachment.bytes)
        .file_name(attachment.filename)
        .mime_str(mime)
        .map_err(|_| PortalError::InvalidConfiguration)?;
    Ok(fields
        .into_iter()
        .fold(Form::new(), |form, (name, value)| form.text(name, value))
        .part(key.to_owned(), file))
}

async fn read_page(connection: &PortalConnection, page: &Url) -> Result<String, PortalError> {
    html(connection.get(page.clone()).await?).await
}

async fn html(response: Response) -> Result<String, PortalError> {
    let body = response.text().await.map_err(|_| PortalError::Connection)?;
    if body.trim().is_empty() {
        return Err(PortalError::InvalidResponse);
    }
    let document = Html::parse_document(&body);
    let title = document
        .select(&Selector::parse("title").unwrap())
        .next()
        .map(|title| title.text().collect::<String>().to_lowercase())
        .unwrap_or_default();
    if contains_any(
        &title,
        &[
            "session expired",
            "session timeout",
            "login kembali",
            "silahkan login",
            "login required",
            "your session has expired",
        ],
    ) || document
        .select(&Selector::parse("input[name=txt_password]").unwrap())
        .next()
        .is_some()
    {
        return Err(PortalError::SessionExpired);
    }
    if contains_any(
        &title,
        &[
            "500 internal server error",
            "404 not found",
            "403 forbidden",
            "error occurred",
            "server error",
        ],
    ) {
        return Err(PortalError::InvalidResponse);
    }
    Ok(body)
}

fn alerts(document: &Html) -> String {
    let selector = Selector::parse(".alert, .alert-success, .alert-error, .alert-warning, .swal2-title, .swal2-html-container, script").unwrap();
    document
        .select(&selector)
        .filter_map(|node| {
            let text = node.text().collect::<Vec<_>>().join(" ").to_lowercase();
            (node.value().name() != "script"
                || contains_any(&text, &["swal", "alert", "berhasil", "gagal"]))
            .then_some(text)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn attendance_status(body: &str) -> AttendanceOutcome {
    let text = body.to_lowercase();
    let alerts = alerts(&Html::parse_document(body));
    if text.contains("sudah melakukan absensi")
        || contains_any(&alerts, &["sudah absen", "already"])
    {
        AttendanceOutcome::AlreadyMarked
    } else if contains_any(
        &text,
        &[
            "kehadiran anda berhasil",
            "kehadiran anda telah",
            "absensi berhasil",
            "status: hadir",
            "anda telah hadir",
            "tercatat hadir",
            "kehadiran tercatat",
            "absen berhasil disimpan",
            "sukses malakukan absensi",
            "sukses melakukan absensi",
        ],
    ) {
        AttendanceOutcome::Marked
    } else if contains_any(
        &text,
        &[
            "kode salah",
            "kode tidak valid",
            "invalid",
            "kode tidak ditemukan",
            "data kelas tidak ditemukan",
            "hasil validasi",
        ],
    ) {
        AttendanceOutcome::InvalidCode
    } else if contains_any(
        &text,
        &[
            "expired",
            "kedaluwarsa",
            "kadaluarsa",
            "waktu habis",
            "belum dibuka",
            "sudah ditutup",
            "berakhir pada jam",
        ],
    ) {
        AttendanceOutcome::Expired
    } else {
        AttendanceOutcome::Failed
    }
}

fn upload_status(body: &str) -> UploadOutcome {
    let document = Html::parse_document(body);
    classify_upload(&alerts(&document), true)
        .or_else(|| {
            let visible = document
                .root_element()
                .descendants()
                .filter_map(|node| {
                    let text = node.value().as_text()?;
                    (!node
                        .ancestors()
                        .filter_map(scraper::ElementRef::wrap)
                        .any(|element| {
                            matches!(element.value().name(), "script" | "style" | "head")
                        }))
                    .then_some(text.text.as_ref())
                })
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            classify_upload(&visible, false)
        })
        .unwrap_or(UploadOutcome::Unverified)
}

fn classify_upload(text: &str, is_alert: bool) -> Option<UploadOutcome> {
    if contains_any(
        text,
        &[
            "tidak berhasil",
            "gagal",
            "file tidak valid",
            "harus diisi",
            "wajib diisi",
        ],
    ) || (is_alert && contains_any(text, &["error", "failed", "ukuran file", "format file"]))
    {
        Some(UploadOutcome::Failed)
    } else if contains_any(
        text,
        &[
            "sudah ada",
            "sudah diupload",
            "already uploaded",
            "already exists",
        ],
    ) {
        Some(UploadOutcome::AlreadyUploaded)
    } else if contains_any(text, &["sudah lewat", "sudah ditutup"])
        || (is_alert && contains_any(text, &["deadline", "batas waktu"]))
    {
        Some(UploadOutcome::DeadlinePassed)
    } else if contains_any(
        text,
        &["berhasil", "tersimpan", "disimpan", "sukses", "success"],
    ) {
        Some(UploadOutcome::Uploaded)
    } else {
        None
    }
}

fn assignment_state(body: &str, page: &Url, target: AssignmentTarget) -> UploadOutcome {
    let document = Html::parse_document(body);
    let links = Selector::parse("a[href]").unwrap();
    let mut candidates = Vec::new();
    let mut uploaded_file = false;
    static ASSIGNMENT_FILENAME: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(\d+)-(\d+)-").unwrap());
    for href in document
        .select(&links)
        .filter_map(|link| link.value().attr("href"))
    {
        let Ok(link) = page.join(href) else { continue };
        if link.origin() != page.origin() {
            continue;
        }
        let query: BTreeMap<_, _> = link.query_pairs().collect();
        if query.get("act").is_some_and(|act| act == "jobdel")
            && query.get("pertemuan").and_then(|value| value.parse().ok())
                == Some(target.meeting_number)
            && let (Some(id), Some(discussion)) = (query.get("id"), query.get("idx"))
            && !id.is_empty()
            && !discussion.is_empty()
        {
            candidates.push(discussion.parse::<u64>().ok());
        }
        uploaded_file |= link
            .path()
            .to_ascii_lowercase()
            .contains("/files/tugasmhs/")
            && link.path().rsplit('/').next().is_some_and(|name| {
                ASSIGNMENT_FILENAME.captures(name).is_none_or(|captures| {
                    captures[1].parse().ok() == Some(target.course_id)
                        && captures[2].parse().ok() == Some(target.meeting_number)
                })
            });
    }
    if uploaded_file || candidates.len() == 1 || candidates.contains(&Some(target.discussion_id)) {
        UploadOutcome::Uploaded
    } else if has_upload_form(&document) {
        UploadOutcome::NotUploaded
    } else {
        UploadOutcome::Unverified
    }
}

fn has_upload_form(document: &Html) -> bool {
    let forms = Selector::parse("form").unwrap();
    let files = Selector::parse("input[type=file]").unwrap();
    document.select(&forms).any(|form| {
        if form.select(&files).next().is_some() {
            return true;
        }
        if form.child_elements().next().is_some()
            || !form
                .parent()
                .and_then(scraper::ElementRef::wrap)
                .is_some_and(|parent| {
                    matches!(
                        parent.value().name(),
                        "table" | "tbody" | "thead" | "tfoot" | "tr"
                    )
                })
        {
            return false;
        }
        for element in std::iter::once(form)
            .chain(form.ancestors().filter_map(scraper::ElementRef::wrap))
            .take_while(|element| element.value().name() != "table")
        {
            for sibling in element
                .next_siblings()
                .filter_map(scraper::ElementRef::wrap)
            {
                for node in sibling.descendent_elements() {
                    if forms.matches(&node) {
                        return false;
                    }
                    if files.matches(&node) {
                        return true;
                    }
                }
            }
        }
        false
    })
}

fn exam_type(text: &str) -> Option<&'static str> {
    static TYPE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)\b(UTS|UAS|SP)\b").unwrap());
    let matched = TYPE.find(text)?.as_str();
    ["UTS", "UAS", "SP"]
        .into_iter()
        .find(|kind| kind.eq_ignore_ascii_case(matched))
}

fn exam_records(body: &str, page: &Url, kind: Option<&str>) -> BTreeSet<String> {
    let document = Html::parse_document(body);
    let rows = Selector::parse("tr").unwrap();
    let links = Selector::parse("a[href]").unwrap();
    document
        .select(&links)
        .filter_map(|anchor| {
            let url = page.join(anchor.value().attr("href")?).ok()?;
            if url.origin() != page.origin() {
                return None;
            }
            let row_type = anchor
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .find(|element| rows.matches(element))
                .and_then(|row| exam_type(&row.text().collect::<Vec<_>>().join(" ")))
                .or_else(|| exam_type(url.path()));
            if matches!((kind, row_type), (Some(expected), Some(actual)) if expected != actual) {
                return None;
            }
            let label = anchor.text().collect::<String>().to_lowercase();
            let path = url.path().to_lowercase();
            let query: BTreeMap<_, _> = url.query_pairs().collect();
            if query.get("act").is_some_and(|act| act == "jobdelujian") {
                query
                    .get("id")
                    .filter(|id| id.parse::<u64>().is_ok())
                    .map(|id| format!("delete:{id}"))
            } else if !contains_any(&format!("{path} {label}"), &["soal", "jobdelujian"])
                && (path.contains("/files/tugasmhs/")
                    || (contains_any(&label, &["open jawaban", "lihat jawaban"])
                        && !contains_any(&label, &["upload", "unggah", "kirim"])
                        && !url.query().unwrap_or_default().contains("act=sendujian")))
            {
                Some(format!("file:{url}"))
            } else {
                None
            }
        })
        .collect()
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_form_recovers_reparented_file_control_but_not_unrelated_input() {
        let html = Html::parse_document(
            "<table><tr><td>Header</td></tr><form><tr><td><input type=file></td></tr></form></table>",
        );
        assert!(
            html.select(&Selector::parse("form input[type=file]").unwrap())
                .next()
                .is_none()
        );
        assert!(has_upload_form(&html));
        assert!(!has_upload_form(&Html::parse_document(
            "<table><form></form><tr><td><form></form><input type=file></td></tr></table>",
        )));
    }
}

use laravel::{db, db::values, http::UploadedFile};
use scraper::{Html, Selector};
use sha2::{Digest, Sha256};

use super::queue::{deadline, enqueue, outbox, run_submission, storage};
use super::*;
use crate::{
    actions::{
        AssignmentTarget, Attachment, Fields, OnlineUpload, OutboxAction,
        SipandaiSubmissionService, UploadContext, UploadOutcome, UploadTarget,
    },
    http::requests::{
        SipandaiAssignmentDeleteRequest, SipandaiAssignmentUploadRequest,
        SipandaiExamDetailRequest, SipandaiExamUploadRequest,
    },
    models::ExamSubmissionRecord,
};

const TARGET_MISSING: &str = "Target upload tugas belum bisa ditentukan untuk meeting ini.";
const EXAM_MISSING: &str = "Ujian tidak ditemukan di daftar ujian kamu.";

fn form_context() -> RequestContext<'static> {
    RequestContext {
        has_campus_session_token: true,
        ..RequestContext::default()
    }
}

async fn attachment(file: UploadedFile) -> laravel::Result<Attachment> {
    Ok(Attachment {
        filename: file.client_name().into(),
        mime_type: file
            .content_type()
            .unwrap_or("application/octet-stream")
            .into(),
        bytes: file
            .bytes()
            .await
            .map_err(|error| laravel::Error::new(500, error))?,
    })
}

fn fields(value: Option<Value>) -> Fields {
    value
        .and_then(|value| value.as_object().cloned())
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key, value.as_str()?.to_owned())))
        .collect()
}

fn reject(message: &str, code: u16) -> Response {
    action_response(false, message, Value::Null, code, Value::Null)
}

pub(crate) async fn assignment_upload(mut request: Request) -> laravel::Result<Response> {
    let form = match validate_body::<SipandaiAssignmentUploadRequest>(&mut request, &form_context())
        .await?
    {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    let Some(file) = form.attachment else {
        return Ok(reject("File tugas wajib diunggah.", 422));
    };
    let file = attachment(file).await?;
    let request = &request;
    Ok(handle(
        request,
        "Upload tugas gagal diproses",
        async move |context| {
            let ids = if let Some(ids) = form.id.zip(form.pertemuan) {
                Some(ids)
            } else if let Some(meeting) = form.meeting_id {
                let read = context
                    .read(
                        "meeting_detail",
                        json!({"meeting_id":meeting,"courses_id":form.courses_id}),
                    )
                    .await?;
                read.data.and_then(|data| {
                    let href = data["assignment_info"]["upload_link"].as_str()?;
                    let reference = reqwest::Url::parse(data["request_url"].as_str()?).ok()?;
                    let url = context
                        .portal
                        .client
                        .guard()
                        .resolve(href, &reference)
                        .ok()?;
                    let params: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
                    if params.get("courses_id")?.parse::<i64>().ok()? != form.courses_id {
                        return None;
                    }
                    let id = params.get("id")?.parse::<i64>().ok()?;
                    let number = params.get("pertemuan")?.parse::<i64>().ok()?;
                    (id > 0 && number > 0).then_some((id, number))
                })
            } else {
                None
            };
            let Some((id, number)) = ids else {
                return Ok(reject(TARGET_MISSING, 422));
            };
            upload(
                request,
                &context,
                UploadTarget::Assignment(AssignmentTarget {
                    course_id: form.courses_id as u64,
                    discussion_id: id as u64,
                    meeting_number: number as u64,
                }),
                file,
                fields(form.form_values),
                deadline(form.deadline.as_deref()),
            )
            .await
        },
    )
    .await)
}

async fn exam_from_list(
    context: &Context,
    id: i64,
) -> Result<(bool, Option<Value>), SnapshotError> {
    let read = context.read("exams", Value::Null).await?;
    let read = read.data.unwrap_or_default();
    let exams = rows(&read["exams"]);
    Ok((
        !exams.is_empty(),
        exams
            .iter()
            .find(|row| {
                row["id"]
                    .as_i64()
                    .or_else(|| row["id"].as_str()?.parse().ok())
                    == Some(id)
            })
            .cloned(),
    ))
}

fn exam_class(exam: Option<&Value>) -> Option<String> {
    static CLASS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bUjian\s*:\s*(TEORI|PRAKTIKUM)\b").unwrap());
    Some(CLASS.captures(exam?["schedule"].as_str()?)?[1].to_ascii_uppercase())
}

pub(crate) async fn exam_upload(mut request: Request) -> laravel::Result<Response> {
    let form =
        match validate_body::<SipandaiExamUploadRequest>(&mut request, &form_context()).await? {
            Ok(form) => form,
            Err(response) => return Ok(response),
        };
    let Some(file) = form.attachment else {
        return Ok(reject("File ujian wajib diunggah.", 422));
    };
    let file = attachment(file).await?;
    let request = &request;
    Ok(handle(
        request,
        "Upload ujian gagal diproses",
        async move |context| {
            let mut fields = fields(form.form_values);
            if !context.access.is_offline() {
                match exam_from_list(&context, form.id).await {
                    Ok((true, None)) => return Ok(reject(EXAM_MISSING, 404)),
                    Ok((_, exam))
                        if fields
                            .get("data[kelas]")
                            .is_none_or(|value| value.trim().is_empty()) =>
                    {
                        if let Some(value) = exam_class(exam.as_ref()) {
                            fields.insert("data[kelas]".into(), value);
                        }
                    }
                    Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                        return Err(error);
                    }
                    _ => {}
                }
            }
            upload(
                request,
                &context,
                UploadTarget::Exam(form.id as u64),
                file,
                fields,
                deadline(form.deadline.as_deref()),
            )
            .await
        },
    )
    .await)
}

async fn upload(
    request: &Request,
    context: &Context,
    target: UploadTarget,
    file: Attachment,
    fields: Fields,
    due: Option<laravel::time::Timestamp>,
) -> Outcome {
    if context.access.is_offline() {
        return enqueue(
            request,
            context,
            OutboxAction::Upload {
                target,
                attachment: file,
                fields,
            },
            due,
        )
        .await;
    }
    let config = laravel::config();
    let service = SipandaiSubmissionService::new(
        context.portal.client.clone(),
        config.section::<PortalConfig>(),
    );
    let session_id = PortalSession::of(request).map(|session| session.id());
    let file_name = file.filename.clone();
    let owner = context.access.owner().to_owned();
    let token = context.token.clone();
    let upload = run_submission(move || async move {
        outbox()
            .upload_now(
                &service,
                UploadContext {
                    owner: &owner,
                    token: &token,
                    session_id: session_id.as_deref(),
                },
                target,
                file,
                fields,
            )
            .await
    })
    .await?
    .map_err(storage)?;
    let OnlineUpload::Finished {
        operation_id,
        result,
    } = upload
    else {
        let OnlineUpload::Busy(operation_id) = upload else {
            unreachable!()
        };
        let message = match target {
            UploadTarget::Exam(_) => {
                "Upload ujian ini masih diproses. Tunggu sampai selesai sebelum mengirim lagi."
            }
            UploadTarget::Assignment(_) => {
                "Upload tugas ini masih diproses. Tunggu sampai selesai sebelum mengirim lagi."
            }
        };
        return Ok(action_response(
            false,
            message,
            json!({"status":"in_progress","operation_id":operation_id}),
            409,
            Value::Null,
        ));
    };
    let (status, message, ok) = match result? {
        UploadOutcome::Uploaded => ("uploaded", "File berhasil diupload.", true),
        UploadOutcome::AlreadyUploaded => (
            "already_uploaded",
            "File untuk tugas ini sudah pernah diupload.",
            false,
        ),
        UploadOutcome::DeadlinePassed => (
            "deadline_passed",
            "Batas waktu pengumpulan sudah lewat.",
            false,
        ),
        UploadOutcome::Failed => ("upload_failed", "Upload gagal diproses.", false),
        UploadOutcome::NotUploaded => ("not_uploaded", "File belum masuk ke portal.", false),
        UploadOutcome::Unverified => ("unknown", "Portal tidak memberi jawaban yang pasti.", false),
    };
    let mut data = json!({"status":status,"operation_id":operation_id,"file_name":file_name});
    let datasets: &'static [&'static str] = match target {
        UploadTarget::Assignment(target) => {
            data["course_id"] = json!(target.course_id);
            data["discussion_id"] = json!(target.discussion_id);
            data["meeting_number"] = json!(target.meeting_number);
            &["dashboard", "assignments", "class_detail", "meeting_detail"]
        }
        UploadTarget::Exam(id) => {
            data["exam_id"] = json!(id);
            &["exams"]
        }
    };
    if ok || status == "unknown" {
        if ok && let UploadTarget::Assignment(target) = target {
            let _ = context
                .portal
                .repository
                .patch_assignment_uploaded(
                    &context.access,
                    target.course_id,
                    target.discussion_id,
                    target.meeting_number,
                )
                .await;
        }
        let _ = context
            .portal
            .repository
            .invalidate(&context.access, datasets)
            .await;
        match target {
            UploadTarget::Assignment(target) => {
                let _ = context
                    .queue_dataset_refresh("assignments", Value::Null)
                    .await;
                context
                    .announce_invalidation(
                        datasets,
                        &[format!(
                            "/api/meeting/{}?courses_id={}",
                            target.discussion_id, target.course_id
                        )],
                        &[],
                    )
                    .await;
            }
            UploadTarget::Exam(id) => {
                context
                    .announce_invalidation(datasets, &[format!("/api/exam/{id}")], &[])
                    .await;
            }
        }
    }
    Ok(action_response(
        ok,
        message,
        data,
        if ok { 200 } else { 422 },
        Value::Null,
    ))
}

async fn page(
    context: &Context,
    endpoint: &str,
    params: &[(&str, &str)],
) -> Result<(reqwest::Url, String), SnapshotError> {
    let (_, url) = context
        .portal
        .client
        .endpoint_with_params(endpoint, params)?;
    let connection = context
        .portal
        .sessions
        .connection(&context.token)
        .await?
        .ok_or(PortalError::SessionExpired)?;
    let response = connection.get(url.clone()).await?;
    if !response.status().is_success() {
        return Err(PortalError::InvalidResponse.into());
    }
    Ok((
        url,
        response
            .text()
            .await
            .map_err(|_| PortalError::InvalidResponse)?,
    ))
}

pub(crate) async fn assignment_delete(mut request: Request) -> laravel::Result<Response> {
    let form = match validate_body::<SipandaiAssignmentDeleteRequest>(&mut request, &form_context())
        .await?
    {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    Ok(handle(&request, "Hapus tugas gagal diproses", async |context| {
        let (_, html) = page(&context, "assignment_delete", &[
            ("id", &form.id.to_string()),("idx",&form.idx.to_string()),("pertemuan",&form.pertemuan.to_string()),
        ]).await?;
        let text = {
            let html = Html::parse_document(&html);
            html.root_element().text().collect::<Vec<_>>().join(" ").to_lowercase()
        };
        let (status,message) = if ["tidak ditemukan","not found"].iter().any(|word| text.contains(word)) {
            ("delete_failed","Tugas tidak ditemukan di portal.")
        } else if ["gagal","failed","tidak berhasil","tidak bisa dihapus","tidak dapat dihapus"].iter().any(|word| text.contains(word)) {
            ("delete_failed","Hapus gagal.")
        } else if ["tidak diizinkan","akses ditolak","permission","unauthorized"].iter().any(|word| text.contains(word)) {
            ("permission_denied","Kamu tidak punya izin menghapus tugas ini.")
        } else if ["berhasil dihapus","hapus berhasil","terhapus","deleted"].iter().any(|word| text.contains(word)) {
            ("deleted","Tugas berhasil dihapus.")
        } else {
            ("unknown","Portal tidak memberikan konfirmasi bahwa tugas sudah dihapus.")
        };
        if matches!(status, "deleted" | "unknown") {
            let datasets = ["dashboard", "assignments", "class_detail", "meeting_detail"];
            let _ = context.portal.repository.invalidate(&context.access, &datasets).await;
            let _ = context.queue_dataset_refresh("assignments", Value::Null).await;
            let extra_cache_keys = form
                .courses_id
                .map(|course_id| vec![format!("/api/meeting/{}?courses_id={course_id}", form.idx)])
                .unwrap_or_default();
            context.announce_invalidation(&datasets, &extra_cache_keys, &[]).await;
        }
        let ok = status == "deleted";
        Ok(action_response(ok, message, json!({
            "status":status,"submission_id":form.id,"discussion_id":form.idx,"meeting_number":form.pertemuan,
        }), if ok {200} else {422}, Value::Null))
    }).await)
}

pub(crate) async fn exam_detail(request: Request) -> Response {
    let form = match validate_query::<SipandaiExamDetailRequest>(&request, &["id"]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat detail ujian", async |context| {
        let (listed, exam) = exam_from_list(&context, form.id).await?;
        if listed && exam.is_none() {
            return Ok(reject(EXAM_MISSING, 404));
        }
        if context.access.is_offline() {
            return Err(SnapshotError::Offline);
        }
        let (url, html) = page(
            &context,
            "exam_upload_form",
            &[("id", &form.id.to_string())],
        )
        .await?;
        let (_, submit) = context
            .portal
            .client
            .endpoint_with_params("exam_submit", &[])?;
        let (mut detail, current_records) = parse_exam_detail(
            &html,
            form.id,
            &url,
            submit.as_str(),
            exam.as_ref(),
            context.portal.client.guard(),
        );
        let stored_records = stored_exam_records(&context, form.id, &current_records).await?;
        merge_exam_records(&mut detail, stored_records);
        Ok(action_response(
            true,
            "Exam detail retrieved successfully.",
            json!({"exam_detail":detail}),
            200,
            Value::Null,
        ))
    })
    .await
}

fn parse_exam_detail(
    html: &str,
    id: i64,
    url: &reqwest::Url,
    submit: &str,
    exam: Option<&Value>,
    guard: &crate::portal::PortalUrlGuard,
) -> (Value, Vec<Value>) {
    let doc = Html::parse_document(html);
    let select = |selector| Selector::parse(selector).unwrap();
    let text = |selector| {
        doc.select(&select(selector))
            .next()
            .map(|node| node.text().collect::<Vec<_>>().join(" ").trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let file = doc.select(&select("form input[type=file]")).next();
    let open = file.is_some();
    let file_field = file.and_then(|node| node.attr("name")).unwrap_or("file");
    let mut fields = Fields::new();
    let mut editable = Vec::new();
    let mut input_exam_type = None;
    let scope = file
        .and_then(|node| {
            node.ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .find(|ancestor| ancestor.value().name() == "form")
        })
        .or_else(|| {
            doc.select(&select(
                "form[action*='sentujian'], form[action*='sendujian']",
            ))
            .next()
        })
        .or_else(|| doc.select(&select("form")).next());
    if let Some(scope) = scope {
        for node in scope.select(&select(
            "input[name]:not([type=file]), select[name], textarea[name]",
        )) {
            let name = node.attr("name").unwrap();
            if matches!(node.attr("type"), Some("radio" | "checkbox"))
                && node.attr("checked").is_none()
            {
                continue;
            }
            let value = node
                .select(&select("option[selected]"))
                .next()
                .or_else(|| node.select(&select("option")).next())
                .map(|option| {
                    option
                        .attr("value")
                        .map(str::to_owned)
                        .unwrap_or_else(|| option.text().collect::<String>().trim().to_owned())
                })
                .unwrap_or_else(|| node.attr("value").unwrap_or_default().to_owned());
            if name == "data[tipe]" && node.value().name() == "input" {
                let kind = exam_kind(&value);
                input_exam_type = Some(input_exam_type.flatten().or(kind));
            }
            fields.insert(name.to_owned(), value);
            if node.attr("type") != Some("hidden") && !matches!(name, "data[id]" | "id" | "cmd") {
                editable.push(name.to_owned());
            }
        }
    }
    let id_field = if fields.contains_key("id") && !fields.contains_key("data[id]") {
        "id"
    } else {
        "data[id]"
    };
    fields.insert(id_field.into(), id.to_string());
    fields
        .entry("cmd".into())
        .or_insert_with(|| "Upload".into());
    if fields
        .get("data[kelas]")
        .is_none_or(|value| value.trim().is_empty())
        && let Some(class) = exam_class(exam)
    {
        fields.insert("data[kelas]".into(), class);
    }
    let alerts: Vec<_> = doc
        .select(&select(".alert"))
        .map(|alert| alert.text().collect::<Vec<_>>().join(" ").trim().to_owned())
        .filter(|alert| !alert.is_empty())
        .collect();
    let exam_type = input_exam_type.unwrap_or_else(|| {
        fields
            .get("data[tipe]")
            .and_then(|value| exam_kind(value))
            .or_else(|| {
                let form = scope?;
                if form.child_elements().next().is_some() {
                    return None;
                }
                let table = form
                    .ancestors()
                    .filter_map(scraper::ElementRef::wrap)
                    .find(|node| node.value().name() == "table")?;
                table
                    .select(&select("input[type=hidden][name='data[tipe]']"))
                    .filter(|field| {
                        field
                            .ancestors()
                            .filter_map(scraper::ElementRef::wrap)
                            .find(|node| node.value().name() == "table")
                            == Some(table)
                    })
                    .filter_map(|field| field.attr("value"))
                    .find_map(exam_kind)
            })
    });
    let mut seen = std::collections::HashSet::new();
    let requirements: Vec<_> = doc
        .select(&select(
            "p, li, small, .help-block, .text-muted, label, h6:not(.app-page-title)",
        ))
        .map(|node| {
            node.text()
                .flat_map(str::split_whitespace)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|text| {
            let lower = text.to_ascii_lowercase();
            ["ujian", "upload", "pdf", "zip", "rar", "maks", "format"]
                .into_iter()
                .any(|word| lower.contains(word))
                && seen.insert(text.clone())
        })
        .take(10)
        .collect();
    let links = select("a[href], iframe[src], embed[src]");
    let normalize = |node: scraper::ElementRef<'_>| {
        node.text()
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let resolve = |href: &str| {
        guard
            .campus_file_url(href)
            .or_else(|| guard.resolve(href, url).ok())
    };
    let mut seen_links = std::collections::HashSet::new();
    let related_links: Vec<_> = doc
        .select(&links)
        .filter_map(|node| {
            let href = node.attr("href").or_else(|| node.attr("src"))?;
            let label = node
                .attr("title")
                .map(str::to_owned)
                .unwrap_or_else(|| normalize(node));
            let signal = format!("{href} {label}").to_ascii_lowercase();
            if href.is_empty()
                || href.starts_with('#')
                || ![
                    "ujian", "soal", "jawaban", "lampiran", "download", "hapus", "delete", ".pdf",
                    ".zip", ".rar", ".doc",
                ]
                .iter()
                .any(|word| signal.contains(word))
            {
                return None;
            }
            let link = resolve(href)?;
            if !seen_links.insert(link.clone()) {
                return None;
            }
            let downloadable = guard.campus_file_url(link.as_str()).is_some();
            let kind = if downloadable {
                "file"
            } else if signal.contains("hapus") || signal.contains("delete") {
                "action"
            } else {
                "link"
            };
            let label = if label.is_empty() {
                exam_filename(&link)
            } else {
                label
            };
            Some(json!({"text":label,"url":link.as_str(),"type":kind,"downloadable":downloadable}))
        })
        .take(10)
        .collect();
    let record = |scope: scraper::ElementRef<'_>, cells: Vec<String>| {
        let mut file = None;
        let mut delete = None;
        for node in scope.select(&links) {
            let Some(href) = node.attr("href") else {
                continue;
            };
            let Some(link) = resolve(href) else { continue };
            if link
                .query_pairs()
                .any(|(key, value)| key == "act" && value == "jobdelujian")
            {
                delete.get_or_insert(link);
                continue;
            }
            let label = normalize(node).to_ascii_lowercase();
            if !href.starts_with('#')
                && !format!("{href} {label}")
                    .to_ascii_lowercase()
                    .contains("soal")
                && (link.path().contains("/files/tugasmhs/")
                    || ((label.contains("open jawaban") || label.contains("lihat jawaban"))
                        && !["upload", "unggah", "kirim"]
                            .iter()
                            .any(|word| label.contains(word))
                        && !href.contains("act=sendujian")))
            {
                file.get_or_insert(link);
            }
        }
        if file.is_none() && delete.is_none() {
            return None;
        }
        let submission_id = delete.as_ref().and_then(|link| {
            link.query_pairs()
                .find(|(key, _)| key == "id")?
                .1
                .parse::<i64>()
                .ok()
        });
        Some(json!({"exam_id":id,"submission_id":submission_id,
            "file_url":file.as_ref().map(reqwest::Url::as_str),"file_name":file.as_ref().map(exam_filename),
            "delete_url":delete.as_ref().map(reqwest::Url::as_str),"uploaded_at_label":cells.get(1),
            "exam_type":cells.get(2),"description":cells.get(3),"is_stored":false}))
    };
    let mut submissions: Vec<_> = doc
        .select(&select("tr"))
        .filter_map(|row| record(row, row.select(&select("td, th")).map(normalize).collect()))
        .collect();
    if submissions.is_empty()
        && let Some(record) = record(doc.root_element(), Vec::new())
    {
        submissions.push(record);
    }
    let mut seen = std::collections::HashSet::new();
    submissions.retain(|record| seen.insert(exam_record_identity(record)));
    let current: Vec<_> = submissions
        .iter()
        .filter(|record| matches_exam_kind(record, exam_type))
        .collect();
    let status = if current.is_empty() {
        "not_uploaded"
    } else {
        "uploaded"
    };
    let course = exam.map(|exam| {
        json!({"code":exam["course_code"],"name":exam["course_name"],
        "schedule":exam["schedule"].as_str().filter(|schedule| !schedule.is_empty()),
        "lecturer":exam["lecturer"],"status":exam["status"]})
    });
    let detail = json!({"exam_id":id,"exam_type":exam_type,"request_url":url.as_str(),"metadata_url":url.as_str(),"submit_url":submit,
        "title":text("title, h1, h2, .card-title, .title"),
        "description":text(".card-body p, form p, .text-muted, .help-block"),"status":status,
        "alerts":alerts,"requirements":requirements,"related_links":related_links,"submissions":current,
        "course":course,"form":{"action_url":submit,"get_url":url.as_str(),"post_url":submit,
        "method":"POST","enctype":"multipart/form-data","file_field":file_field,"available":true,
        "portal_form_open":open,"available_via_direct_submit":!open,"fields":fields,"editable_fields":editable}});
    (detail, submissions)
}

fn exam_record_identity(record: &Value) -> String {
    if let Some(id) = record["submission_id"].as_i64() {
        format!("submission:{id}")
    } else if let Some(url) = record["delete_url"].as_str() {
        format!("delete:{}", url.to_ascii_lowercase())
    } else {
        format!(
            "file:{}",
            record["file_url"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
        )
    }
}

async fn stored_exam_records(
    context: &Context,
    exam_id: i64,
    current_records: &[Value],
) -> laravel::Result<Vec<Value>> {
    use ExamSubmissionRecord as Record;

    let Ok(Some(session)) = context.portal.sessions.get_session(&context.token).await else {
        return Ok(vec![]);
    };
    let username = session.username;
    if username.is_empty() {
        return Ok(vec![]);
    }
    let Ok(connection) = db::default_connection() else {
        return Ok(vec![]);
    };
    if !connection
        .schema()
        .has_table("exam_submission_records")
        .await
        .unwrap_or(false)
    {
        return Ok(vec![]);
    }
    for record in current_records {
        let identity = exam_record_identity(record);
        let record_key = hex::encode(Sha256::digest(format!("{username}|{exam_id}|{identity}")));
        let now = laravel::now().timestamp();
        connection
            .table("exam_submission_records")
            .upsert(
                [values! {
                    record_key: record_key,
                    username: username.clone(),
                    exam_id: exam_id,
                    submission_id: record["submission_id"].as_i64(),
                    file_url: record["file_url"].as_str().map(str::to_owned),
                    file_name: record["file_name"].as_str().map(str::to_owned),
                    delete_url: record["delete_url"].as_str().map(str::to_owned),
                    uploaded_at_label: record["uploaded_at_label"].as_str().map(str::to_owned),
                    exam_type: record["exam_type"].as_str().map(str::to_owned),
                    description: record["description"].as_str().map(str::to_owned),
                    source: "detail",
                    metadata: json!([]),
                    last_seen_at: now,
                    created_at: now,
                    updated_at: now,
                }],
                ["record_key"],
                [
                    "username",
                    "exam_id",
                    "submission_id",
                    "file_url",
                    "file_name",
                    "delete_url",
                    "uploaded_at_label",
                    "exam_type",
                    "description",
                    "source",
                    "metadata",
                    "last_seen_at",
                    "updated_at",
                ],
            )
            .await?;
    }
    Ok(Record::query()
        .filter(Record::exam_id.eq(exam_id))
        .filter(Record::username.eq(username))
        .latest(Record::last_seen_at).latest(Record::id)
        .limit(10).get().await?
        .into_iter().map(|record| json!({
            "exam_id":record.exam_id,"submission_id":record.submission_id,
            "file_url":record.file_url,"file_name":record.file_name,"delete_url":record.delete_url,
            "uploaded_at_label":record.uploaded_at_label,"exam_type":record.exam_type,"description":record.description,
            "source":record.source,"last_seen_at":record.last_seen_at.map(|time| time.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()),
            "is_stored":true,
        })).collect())
}

fn merge_exam_records(detail: &mut Value, mut stored: Vec<Value>) {
    let current = rows(&detail["submissions"]);
    let kind = detail["exam_type"].as_str();
    stored.retain(|record| matches_exam_kind(record, kind));
    let latest = current
        .iter()
        .chain(&stored)
        .find(|record| !record["submission_id"].is_null())
        .or_else(|| current.first())
        .or_else(|| stored.first())
        .cloned();
    detail["stored_submissions"] = json!(stored);
    detail["latest_submission"] = json!(latest);
}

fn matches_exam_kind(record: &Value, expected: Option<&str>) -> bool {
    static KIND_IN_FILENAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)-(UTS|UAS|SP)-").unwrap());
    let actual = record["exam_type"]
        .as_str()
        .and_then(exam_kind)
        .or_else(|| {
            let file = record["file_name"]
                .as_str()
                .or_else(|| record["file_url"].as_str())?;
            exam_kind(KIND_IN_FILENAME.captures(file)?.get(1)?.as_str())
        });
    expected.is_none() || actual.is_none() || expected == actual
}

fn exam_kind(value: &str) -> Option<&'static str> {
    value
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .find_map(|word| {
            ["UTS", "UAS", "SP"]
                .into_iter()
                .find(|kind| word.eq_ignore_ascii_case(kind))
        })
}

fn exam_filename(url: &reqwest::Url) -> String {
    url.path_segments()
        .and_then(|mut parts| parts.next_back())
        .filter(|part| !part.is_empty())
        .map(|part| {
            percent_encoding::percent_decode_str(part)
                .decode_utf8_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| url.to_string())
}

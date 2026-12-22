use super::*;
use crate::{
    actions::{AttendanceOutcome, AttendanceTarget, OutboxAction, SipandaiSubmissionService},
    http::requests::SipandaiAttendanceRequest,
};

pub(super) fn action_response(
    ok: bool,
    message: &str,
    data: Value,
    status: u16,
    meta: Value,
) -> Response {
    let mut body = error_envelope(message, false);
    body["success"] = json!(ok);
    body["status"] = json!(if ok { "success" } else { "error" });
    body["data"] = data;
    let fields = body["meta"].as_object_mut().unwrap();
    fields.remove("campus_session_valid");
    if let Some(meta) = meta.as_object() {
        fields.extend(meta.clone());
    }
    Response::new(Json(body)).with_status(status)
}

pub(crate) async fn today_attendance(request: Request) -> Response {
    handle(&request, "Gagal memuat absensi hari ini", async |context| {
        let result = context
            .read("dashboard", json!({"section":"attendance"}))
            .await;
        Ok(match result {
            Ok(read) => action_response(
                true,
                "Attendance shortcuts retrieved successfully.",
                read.data.unwrap_or_default(),
                200,
                Value::Null,
            ),
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => {
                return Err(SnapshotError::Portal(PortalError::SessionExpired));
            }
            Err(_) => action_response(
                false,
                "Gagal memuat absensi hari ini.",
                Value::Null,
                500,
                Value::Null,
            ),
        })
    })
    .await
}

pub(crate) async fn mark_attendance(mut request: Request) -> laravel::Result<Response> {
    let form = match validate_body::<SipandaiAttendanceRequest>(
        &mut request,
        &RequestContext {
            has_campus_session_token: true,
            ..RequestContext::default()
        },
    )
    .await?
    {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    Ok(handle(&request, "Absensi gagal diproses.", async |context| {
        let target = match form.courseid.zip(form.modulesid) {
            Some((course, module)) => AttendanceTarget {
                course_id: course as u64,
                module_id: module as u64,
                meeting_number: form.pertemuan.map(|number| number as u64),
            },
            None => {
                let failure = |message| action_response(false, message, Value::Null, 422, Value::Null);
                let Some(shortcut) = form.shortcut_context else {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                };
                let Some(class_id) = shortcut.class_id else {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                };
                let params = super::reads::class_params(&context, class_id).await?;
                let matches_id = |value: &Value, id: Option<i64>| {
                    id.is_some_and(|id| value.as_i64().or_else(|| value.as_str()?.parse().ok()) == Some(id))
                };
                if !params.is_some_and(|params| matches_id(&params["course_id"], shortcut.course_id)
                    && matches_id(&params["dosen_id"], shortcut.dosen_id)) {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                }
                let read = context.portal.repository.read(
                    &context.access,
                    &key("dashboard", json!({"section":"attendance"})),
                    true,
                ).await?;
                if !context.access.is_offline() && read.meta["status"] != "synced" {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                }
                let data = read.data.unwrap_or_default();
                let mut classes = rows(&data["classes"]).iter()
                    .filter(|class| matches_id(&class["courses_id"], shortcut.course_id));
                let Some(class) = classes.next().filter(|_| classes.next().is_none()) else {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                };
                if class["attendance_target_reliable"] != true {
                    return Ok(failure("Materi pertemuan hari ini belum diunggah dosen, jadi absensi belum bisa dikirim dari sini. Buka pertemuannya dari halaman Kelas."));
                }
                let id = |field: &str| class[field].as_u64().or_else(|| class[field].as_str()?.parse().ok());
                let Some((course_id, module_id)) = id("courses_id").zip(id("meeting_id")) else {
                    return Ok(failure("Target absensi terbaru belum bisa ditentukan untuk kelas ini."));
                };
                AttendanceTarget { course_id, module_id, meeting_number: id("meeting_number") }
            }
        };
        let mut fields = form.form_values.as_ref()
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_owned()))
            .collect::<crate::actions::Fields>();
        fields.insert("kode".into(), form.kode);
        if context.access.is_offline() {
            return super::queue::enqueue(&request, &context, OutboxAction::Attendance { target, fields },
                super::queue::deadline(form.deadline.as_deref())).await;
        }
        let sent_fields: Vec<_> = fields.keys().cloned().collect();
        let config = laravel::config();
        let service = SipandaiSubmissionService::new(context.portal.client.clone(), config.section::<PortalConfig>());
        let outcome = match service.submit_attendance(&context.token, target, fields).await {
            Ok(outcome) => outcome,
            Err(PortalError::SessionExpired) => {
                if let Some(session) = PortalSession::of(&request) {
                    session.forget("campus_session_token");
                    session.forget("campus_user_info");
                }
                return Ok(action_response(false, "Sesi kampus sudah berakhir. Silakan masuk lagi.", Value::Null, 401, Value::Null));
            }
            Err(_) => return Ok(action_response(false, "Absensi gagal diproses.", Value::Null, 500, Value::Null)),
        };
        let (status, message) = match outcome {
            AttendanceOutcome::Marked => ("marked", "Absensi berhasil dicatat."),
            AttendanceOutcome::AlreadyMarked => ("already_marked", "Kehadiran sudah tercatat untuk pertemuan ini."),
            AttendanceOutcome::InvalidCode => ("invalid_code", "Kode absen salah."),
            AttendanceOutcome::Expired => ("expired", "Sesi absensi sudah ditutup atau belum dibuka."),
            AttendanceOutcome::Failed => ("failed", "Absensi gagal dicatat. Periksa kode lalu coba lagi."),
        };
        let ok = outcome.is_success();
        let mut data = json!({"status":status,"course_id":target.course_id,"discussion_id":target.module_id,
            "meeting_number":target.meeting_number,"redirect_history":[],"sent_fields":sent_fields});
        if ok {
            let time = (chrono::Utc::now() + chrono::TimeDelta::hours(7)).format("%H:%M").to_string();
            let _ = context.portal.repository.patch_attendance(
                &context.access,
                target.course_id,
                target.module_id,
                &time,
                outcome == AttendanceOutcome::Marked,
            ).await;
            let datasets = ["dashboard", "assignments", "class_detail", "meeting_detail"];
            let _ = context.portal.repository.invalidate(&context.access, &datasets).await;
            let _ = context
                .queue_dataset_refresh("dashboard", json!({"section": "attendance"}))
                .await;
            context
                .announce_invalidation(
                    &datasets,
                    &[format!(
                        "/api/meeting/{}?courses_id={}",
                        target.module_id, target.course_id
                    )],
                    &[],
                )
                .await;
            data["attendance"] = json!({"already_marked":true,"status":"present","label":"Hadir","time":time});
        }
        Ok(action_response(ok, message, data, if ok {200} else {422}, Value::Null))
    }).await)
}

async fn action_read(
    request: Request,
    dataset: &'static str,
    field: &'static str,
    message: &'static str,
    failure: &'static str,
) -> Response {
    handle(&request, failure, async |context| {
        match context.read(dataset, Value::Null).await {
            Ok(read) => {
                let data = read.data.unwrap_or_default();
                let message = if dataset == "exams" && data["source"] == "class_schedule_fallback" {
                    "Exam list retrieved from class schedule fallback."
                } else {
                    message
                };
                Ok(action_response(true, message, json!({field: empty_array(&data[field])}), 200, read.meta))
            }
            Err(SnapshotError::Offline) => Ok(action_response(false, "Data ini belum tersimpan di arsip WeCIC, jadi belum bisa dibuka selama mode offline.", Value::Null, 503, json!({"offline": true}))),
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => {
                if let Some(session) = PortalSession::of(&request) {
                    session.forget("campus_session_token");
                    session.forget("campus_user_info");
                }
                Ok(action_response(false, "Sesi kampus sudah berakhir. Silakan masuk lagi.", Value::Null, 401, Value::Null))
            }
            Err(_) => Ok(action_response(false, failure, Value::Null, 500, Value::Null)),
        }
    }).await
}

pub(crate) async fn pending_assignments(request: Request) -> Response {
    action_read(
        request,
        "assignments",
        "assignments",
        "Pending assignments retrieved successfully.",
        "Gagal memuat daftar tugas.",
    )
    .await
}

pub(crate) async fn exams(request: Request) -> Response {
    action_read(
        request,
        "exams",
        "exams",
        "Exam list retrieved successfully.",
        "Gagal memuat daftar ujian.",
    )
    .await
}

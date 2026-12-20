use super::*;
use laravel::Application;
use laravel::config::Env;
use laravel::http::client::Attachment;
use laravel::http::{IntoResponse, Json, Method, Request, Response};
use laravel::testing::MakesHttpRequests;
use serde_json::{Value, json};

fn input(value: Value) -> Input {
    value.as_object().unwrap().clone()
}

fn valid<T: FormRequest>(value: Value, context: &RequestContext<'_>) -> T {
    T::validate_json(input(value), context).unwrap_or_else(|errors| panic!("{errors:?}"))
}

fn invalid<T: FormRequest>(value: Value, context: &RequestContext<'_>) -> FormErrors {
    T::validate_json(input(value), context)
        .err()
        .expect("invalid input")
}

macro_rules! accepts_and_rejects {
    ($name:ident, $form:ident, $valid:expr, $invalid:expr, $field:literal, $message:literal) => {
        #[test]
        fn $name() {
            let context = RequestContext::default();
            valid::<$form>($valid, &context);
            let errors = invalid::<$form>($invalid, &context);
            assert!(
                errors.errors[$field].contains(&$message.to_owned()),
                "{errors:?}"
            );
        }
    };
}

accepts_and_rejects!(
    archive_class,
    PortalArchiveClassRequest,
    json!({"id": "1"}),
    json!({"id": 0}),
    "id",
    "Id kelas tidak valid."
);
accepts_and_rejects!(
    account_destroy,
    PortalAccountDestroyRequest,
    json!({"confirm": "on"}),
    json!({"confirm": false}),
    "confirm",
    "Konfirmasi dulu sebelum menghapus akun."
);
accepts_and_rejects!(
    archive_destroy,
    PortalArchiveDestroyRequest,
    json!({"confirm": 1}),
    json!({"confirm": "0"}),
    "confirm",
    "Konfirmasi dulu sebelum menghapus arsip."
);
accepts_and_rejects!(
    announcements,
    PortalAnnouncementRequest,
    json!({"page": 500}),
    json!({"page": 501}),
    "page",
    "Nomor halaman maksimal 500."
);
accepts_and_rejects!(
    archive_versions,
    PortalArchiveVersionIndexRequest,
    json!({"params_hash": "0123456789abcdef0123456789abcdef"}),
    json!({"params_hash": "0123456789ABCDEF0123456789ABCDEF"}),
    "params_hash",
    "Penanda parameter tidak valid."
);
accepts_and_rejects!(
    background_sync,
    PortalBackgroundSyncRequest,
    json!({"enabled": "0", "password": null}),
    json!({"enabled": "false"}),
    "enabled",
    "Pilih aktif atau nonaktif."
);
accepts_and_rejects!(
    class_parameters,
    PortalClassParameterRequest,
    json!({"id":1,"dosen_id":1,"course_id": 9_999_999_999_u64}),
    json!({"id":1,"dosen_id":1,"course_id": 10_000_000_000_u64}),
    "course_id",
    "Course ID must be a positive number of at most 10 digits"
);
accepts_and_rejects!(
    krs,
    PortalKrsDetailRequest,
    json!({"id":"1"}),
    json!({"id":"0"}),
    "id",
    "Parameter id KRS harus berupa angka positif."
);
accepts_and_rejects!(
    login,
    PortalLoginRequest,
    json!({"username":"user","password":" pass ","background_sync":"1"}),
    json!({"username":"user","password":"pass","background_sync":"on"}),
    "background_sync",
    "Pilihan sinkronisasi background tidak valid."
);
accepts_and_rejects!(
    token_login,
    PortalTokenLoginRequest,
    json!({"username":"user","password":" pass ","device_name":null}),
    json!({"username":"user","password":"pass","device_name":6}),
    "device_name",
    "Nama perangkat tidak valid."
);
accepts_and_rejects!(
    notification_index,
    PortalNotificationIndexRequest,
    json!({"limit":"50","unread":false}),
    json!({"limit":"51"}),
    "limit",
    "Jumlah notifikasi maksimal 50."
);
accepts_and_rejects!(
    notification_read,
    PortalNotificationReadRequest,
    json!({"all":"true","up_to":"45"}),
    json!({"ids":[23,0]}),
    "ids.1",
    "Id notifikasi tidak valid."
);
accepts_and_rejects!(
    thesis_search,
    PortalThesisSearchRequest,
    json!({"ta":"2024/2025","sort":"relevansi","per_page":10}),
    json!({"ta":"2024-2025"}),
    "ta",
    "Tahun akademik harus berformat yyyy/yyyy, misalnya 2023/2024."
);
accepts_and_rejects!(
    transcript,
    PortalTranscriptRequest,
    json!({"target_ipk":"4.0","next_sks":"24"}),
    json!({"target_ipk":"3.0"}),
    "next_sks",
    "Rencana SKS wajib diisi bersama target IPK."
);
accepts_and_rejects!(
    meeting,
    AddNotebookMeetingRequest,
    json!({"meeting_id":"00012","courses_id":"42"}),
    json!({"meeting_id":"one","courses_id":"42"}),
    "meeting_id",
    "Id pertemuan tidak valid."
);
accepts_and_rejects!(
    ask,
    AskNotebookRequest,
    json!({"question":"éü","source_ids":["10"],"mode":"tutor"}),
    json!({"question":"é"}),
    "question",
    "Pertanyaan terlalu pendek."
);
accepts_and_rejects!(
    feedback,
    FeedbackNotebookRequest,
    json!({"prompt":"Why?","answer":"A detailed answer is given.","mode":"practice_answer"}),
    json!({"prompt":"Why?","answer":"short","mode":"practice_answer"}),
    "answer",
    "Jawabanmu terlalu pendek untuk dinilai. Tulis minimal 20 karakter."
);
accepts_and_rejects!(
    review_import,
    ImportNotebookReviewCardsRequest,
    json!({"only_missed":"0"}),
    json!({"only_missed":"true"}),
    "only_missed",
    "Nilai only_missed harus true atau false."
);
accepts_and_rejects!(
    consent,
    NotebookAiConsentGrantRequest,
    json!({"accept":"yes","consent_key":null}),
    json!({"accept":null}),
    "accept",
    "Centang persetujuan dulu sebelum mengaktifkan AI Notebook."
);
accepts_and_rejects!(
    review_queue,
    NotebookReviewQueueRequest,
    json!({"limit":null}),
    json!({"limit":101}),
    "limit",
    "Jumlah kartu paling banyak 100."
);
accepts_and_rejects!(
    review_card,
    ReviewNotebookCardRequest,
    json!({"grade":"lagi"}),
    json!({"grade":"easy"}),
    "grade",
    "Pilih lagi, sulit, bisa, atau mudah."
);
accepts_and_rejects!(
    store_course,
    StoreCourseNotebookRequest,
    json!({"course_key":"00001"}),
    json!({"course_key":1}),
    "course_key",
    "Mata kuliah tidak valid."
);
accepts_and_rejects!(
    store_note,
    StoreNotebookNoteRequest,
    json!({"content":null,"from_message_id":"1"}),
    json!({"from_message_id":"one"}),
    "from_message_id",
    "Pesan yang disalin tidak valid."
);
accepts_and_rejects!(
    store_notebook,
    StoreNotebookRequest,
    json!({"title":"  Notebook  ","course_key":null}),
    json!({"title":" \t "}),
    "title",
    "Beri judul notebook."
);
accepts_and_rejects!(
    update_review,
    UpdateNotebookReviewCardRequest,
    json!({"suspended":false}),
    json!({}),
    "front",
    "Kirim isi kartu atau status tahannya."
);
accepts_and_rejects!(
    assignment_delete,
    SipandaiAssignmentDeleteRequest,
    json!({"submission_id":"4","discussion_id":"3","meeting_number":"2"}),
    json!({"submission_id":false,"discussion_id":3,"meeting_number":2}),
    "id",
    "Parameter id harus berupa angka."
);
accepts_and_rejects!(
    exam_detail,
    SipandaiExamDetailRequest,
    json!({"id":"+5"}),
    json!({"id":null}),
    "id",
    "Parameter id wajib diisi."
);
accepts_and_rejects!(
    sipandai_meeting,
    SipandaiMeetingDetailRequest,
    json!({"meeting_id":"8","course_id":"9"}),
    json!({"meeting_id":0,"course_id":"9"}),
    "meeting_id",
    "Parameter meeting_id tidak valid."
);
accepts_and_rejects!(
    sipandai_flow,
    SipandaiFlowRequest,
    json!({"discussion_id":"8","courseid":"9","meeting_number":"1"}),
    json!({"discussion_id":"8","courseid":"9","meeting_number":"0"}),
    "pertemuan",
    "The pertemuan field must be at least 1."
);

#[test]
fn api_form_response_preserves_first_error_and_unique_messages() {
    valid::<ApiFormRequest>(json!({}), &RequestContext::default());
    let mut errors = FormErrors::default();
    errors.push("second_in_alphabet", "First.");
    errors.push("second_in_alphabet", "First.");
    errors.push("first_in_alphabet", "Second.");
    assert_eq!(
        ApiFormRequest::error_body(&errors, &RequestContext::default()),
        json!({
            "status":"error","message":"First.","errors":{"second_in_alphabet":["First."],"first_in_alphabet":["Second."]}
        })
    );
}

#[test]
fn class_detail_prefers_route_and_applies_sometimes_to_nullable_pair() {
    let context = RequestContext {
        route: input(json!({"id":"35"})),
        ..Default::default()
    };
    let form = valid::<ClassDetailRequest>(json!({"id":0,"course_id":1}), &context);
    assert_eq!(form.id, 35);
    assert_eq!(form.dosen_id, None);
    let errors = invalid::<ClassDetailRequest>(json!({"dosen_id":null,"course_id":1}), &context);
    assert_eq!(
        errors.errors["dosen_id"],
        ["Parameter dosen_id wajib diisi jika course_id dikirim."]
    );
}

#[test]
fn portal_download_checks_guard_and_accepts_legacy_aliases() {
    let config = crate::config::portal::PortalConfig::from_env(&Env::default());
    let guard = crate::portal::PortalUrlGuard::new(&config).unwrap();
    let context = RequestContext {
        portal_guard: Some(&guard),
        ..Default::default()
    };
    let form = valid::<PortalFileDownloadRequest>(
        json!({"url":"/files/modul/lecture.pdf","filename":" Name.pdf "}),
        &context,
    );
    assert_eq!(form.path, "/files/modul/lecture.pdf");
    assert_eq!(form.name.as_deref(), Some("Name.pdf"));
    let errors = invalid::<PortalFileDownloadRequest>(
        json!({"path":"https://example.com/portal/files/modul/lecture.pdf"}),
        &context,
    );
    assert_eq!(
        errors.errors["path"],
        [
            "Tautan unduhan tidak valid. Hanya file materi, soal, tugas, dan dokumen kampus yang bisa diunduh."
        ]
    );
}

#[test]
fn parameter_validation_uses_the_query_in_its_error_envelope() {
    let context = RequestContext {
        query: input(json!({"id":"bogus"})),
        ..Default::default()
    };
    valid::<PortalParameterValidationRequest>(json!({"id":1,"dosen_id":2,"course_id":3}), &context);
    let errors = invalid::<PortalParameterValidationRequest>(json!({"id":"bogus"}), &context);
    let body = PortalParameterValidationRequest::error_body(&errors, &context);
    assert_eq!(body["message"], "Parameter validation failed");
    assert_eq!(
        body["validation_result"]["provided_params"],
        json!({"id":"bogus","dosen_id":null,"course_id":null})
    );
    assert_eq!(
        body["validation_result"]["errors"]["id"][0],
        "Class ID must be a number"
    );
}

#[test]
fn password_change_preserves_whitespace_and_confirmation() {
    let context = RequestContext::default();
    let form = valid::<PortalPasswordChangeRequest>(
        json!({"data":{"passwordold":" old ","password":" new secret ","konfirm":" new secret "}}),
        &context,
    );
    assert_eq!(form.new_password, " new secret ");
    assert_eq!(form.current_password, " old ");
    let errors = invalid::<PortalPasswordChangeRequest>(
        json!({"current_password":"original","new_password":"original","new_password_confirmation":"different"}),
        &context,
    );
    assert_eq!(
        errors.errors["new_password"],
        [
            "Konfirmasi password baru tidak sesuai.",
            "Password baru harus berbeda dari password lama."
        ]
    );
}

#[test]
fn push_token_checks_platform_only_for_post() {
    let payload = json!({"token":"ExponentPushToken[12345678]","platform":"linux"});
    let context = RequestContext {
        method: Method::DELETE,
        ..Default::default()
    };
    assert!(
        valid::<PortalPushTokenRequest>(payload.clone(), &context)
            .platform
            .is_none()
    );
    let errors = invalid::<PortalPushTokenRequest>(payload, &RequestContext::default());
    assert_eq!(
        errors.errors["platform"],
        ["Platform harus ios, android, atau web."]
    );
}

#[test]
fn refresh_checks_authorization_before_domains() {
    let context = RequestContext::default();
    assert_eq!(
        invalid::<PortalRefreshRequest>(json!({}), &context).status(),
        403
    );
    let context = RequestContext {
        has_campus_session_token: true,
        refreshable_domains: &["profile"],
        ..context
    };
    let form = valid::<PortalRefreshRequest>(json!({"domains":["profile"]}), &context);
    assert_eq!(form.domains, ["profile"]);
    let errors = invalid::<PortalRefreshRequest>(json!({"domains":["class"]}), &context);
    assert_eq!(
        errors.errors["domains.0"],
        ["The selected domains.0 is invalid."]
    );
}

#[test]
fn source_chunks_pairs_message_and_citation() {
    let context = RequestContext::default();
    let form =
        valid::<NotebookSourceChunksRequest>(json!({"around":"0","message":"4","n":"1"}), &context);
    assert_eq!(form.around, Some(0));
    let errors =
        invalid::<NotebookSourceChunksRequest>(json!({"around":1_000_001,"message":4}), &context);
    assert_eq!(errors.errors["around"], ["Posisi potongan tidak valid."]);
    assert!(errors.errors.contains_key("n"));
}

#[test]
fn studio_applies_kind_specific_count_and_wildcards() {
    let context = RequestContext::default();
    let form = valid::<NotebookStudioRequest>(
        json!({"kind":"flashcards","options":{"count":"20","difficulty":"dasar"}}),
        &context,
    );
    assert_eq!(form.options.unwrap().count, Some(20));
    let errors = invalid::<NotebookStudioRequest>(
        json!({"kind":"quiz","options":{"count":20},"practice":{"message_id":1,"missed":[2,"2"]}}),
        &context,
    );
    assert_eq!(
        errors.errors["options.count"],
        ["Jumlah paling banyak 15 untuk kuis."]
    );
    assert!(errors.errors.contains_key("practice.missed.1"));
    assert!(
        invalid::<NotebookStudioRequest>(json!({"kind":"summary","options":{"count":5}}), &context)
            .errors
            .contains_key("options")
    );
}

#[test]
fn notebook_source_checks_kind_and_configured_limits() {
    let context = RequestContext {
        max_notebook_text_chars: 4,
        ..Default::default()
    };
    let form = valid::<StoreNotebookSourceRequest>(
        json!({"type":"archived_file","archived_file_ids":{"a":"1"}}),
        &context,
    );
    assert_eq!(form.archived_file_ids, Some(vec![1]));
    assert_eq!(
        invalid::<StoreNotebookSourceRequest>(json!({"type":"upload"}), &context).errors["file"],
        ["Pilih berkas yang ingin diunggah."]
    );
    assert_eq!(
        invalid::<StoreNotebookSourceRequest>(
            json!({"type":"text","title":"Title","content":"12345"}),
            &context
        )
        .errors["content"],
        ["Catatan terlalu panjang."]
    );
}

#[test]
fn notebook_ai_settings_uses_saved_state_and_checks_custom_endpoint() {
    let allow = |url: &str| url == "https://api.openai.com/v1";
    let context = RequestContext {
        allows_public_ai_endpoint: Some(&allow),
        ..Default::default()
    };
    valid::<UpdateNotebookAiSettingsRequest>(
        json!({"provider":"gemini","gemini_api_key":"key"}),
        &context,
    );
    let errors = invalid::<UpdateNotebookAiSettingsRequest>(
        json!({"gemini_api_key":"with spaces"}),
        &context,
    );
    assert_eq!(
        errors.errors["gemini_api_key"],
        ["API key tidak boleh berisi spasi."]
    );
    let errors = invalid::<UpdateNotebookAiSettingsRequest>(
        json!({"openai_base_url":"https://api.openai.com/v1"}),
        &context,
    );
    assert_eq!(
        errors.errors["openai_api_key"],
        ["Isi API key untuk layanan OpenAI-compatible milikmu."]
    );
    assert_eq!(
        errors.errors["openai_model"],
        ["Isi nama model untuk layanan OpenAI-compatible milikmu."]
    );
    let errors = invalid::<UpdateNotebookAiSettingsRequest>(
        json!({"openai_base_url":"https://localhost"}),
        &context,
    );
    assert_eq!(
        errors.errors["openai_base_url"],
        [
            "Alamat layanan harus HTTPS dan bisa dijangkau dari internet (bukan localhost atau jaringan lokal)."
        ]
    );
}

#[test]
fn notebook_message_excludes_legacy_score_fields_for_new_choices() {
    let context = RequestContext::default();
    let form = valid::<UpdateNotebookMessageRequest>(
        json!({"practice":{"choices":[1,null,"0"],"score":"bad","total":[],"missed":false}}),
        &context,
    );
    let practice = form.practice.unwrap();
    assert_eq!(practice.choices, Some(vec![Some(1), None, Some(0)]));
    assert!(practice.score.is_none() && practice.missed.is_none());
    let errors = invalid::<UpdateNotebookMessageRequest>(
        json!({"practice":{"score":2,"total":1}}),
        &context,
    );
    assert_eq!(
        errors.errors["practice.score"],
        ["Skor tidak boleh melebihi jumlah soal."]
    );
}

#[test]
fn notebook_title_patch_distinguishes_missing_from_null() {
    let context = RequestContext::default();
    let form = valid::<UpdateNotebookRequest>(json!({"context_source_ids":null}), &context);
    assert!(form.context_source_ids.is_null());
    let form = valid::<UpdateNotebookRequest>(json!({"title":"Updated"}), &context);
    assert!(form.context_source_ids.is_missing());
    let errors = invalid::<UpdateNotebookRequest>(json!({"context_source_ids":[7,"7"]}), &context);
    assert_eq!(
        errors.errors["context_source_ids.1"],
        ["Id sumber tidak boleh berulang."]
    );
}

#[test]
fn attendance_normalizes_hex_and_validates_both_payload_shapes() {
    let context = RequestContext::default();
    let form = valid::<SipandaiAttendanceRequest>(
        json!({"course_id":"42","discussion_id":"13","form_values":{"kode":"  A8FC "}}),
        &context,
    );
    assert_eq!(form.kode, "a8fc");
    let form = valid::<SipandaiAttendanceRequest>(
        json!({"kode":"XY-1","shortcut_context":{"class_id":"1","dosen_id":"2","course_id":"3"}}),
        &context,
    );
    assert_eq!(form.shortcut_context.unwrap().course_id, Some(3));
    let errors = invalid::<SipandaiAttendanceRequest>(json!({"kode":"A3"}), &context);
    assert_eq!(
        errors.errors["courseid"],
        ["Parameter courseid/modulesid atau shortcut_context wajib diisi."]
    );
}

fn upload_app() -> Application {
    crate::testing::configure()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/validate-assignment", assignment);
                route.post("/validate-exam", exam);
                route.post("/validate-source", source_upload);
                route.get("/validate-parameters", parameters);
            });
        })
        .create()
}

async fn parameters(request: Request) -> Result<Json<Value>, Response> {
    let form =
        PortalParameterValidationRequest::from_http(request, RequestContext::default()).await?;
    Ok(Json(json!({"id":form.id})))
}

#[laravel::test(app = upload_app)]
async fn portal_parameters_validate_query_input(app: Application) {
    let response = app
        .get("/api/validate-parameters?id=2265&dosen_id=5240&course_id=8810")
        .await;
    response.assert_ok();
    assert_eq!(response.json(), json!({"id":2265}));

    let response = app
        .get("/api/validate-parameters?id=0&dosen_id=5240&course_id=8810")
        .await;
    response.assert_status(422);
    assert_eq!(
        response.json()["validation_result"]["provided_params"]["id"],
        "0"
    );
}

async fn assignment(request: Request) -> Result<Json<Value>, Response> {
    let form =
        SipandaiAssignmentUploadRequest::from_http(request, RequestContext::default()).await?;
    Ok(Json(
        json!({"values":form.form_values,"size":form.attachment.unwrap().size()}),
    ))
}

async fn exam(request: Request) -> Result<Json<Value>, Response> {
    let form = SipandaiExamUploadRequest::from_http(request, RequestContext::default()).await?;
    Ok(Json(
        json!({"values":form.form_values,"size":form.attachment.unwrap().size()}),
    ))
}

async fn source_upload(request: Request) -> impl IntoResponse {
    let validate =
        |_: &laravel::http::UploadedFile| Some("Model tidak dapat membaca berkas.".to_owned());
    StoreNotebookSourceRequest::from_http(
        request,
        RequestContext {
            validate_notebook_upload: Some(&validate),
            ..Default::default()
        },
    )
    .await
    .map(|_| Json(json!({"uploaded":true})))
}

#[laravel::test(app = upload_app)]
async fn sipandai_uploads_validate_detected_files_and_repair_portal_keys(app: Application) {
    for (route, fields) in [
        (
            "validate-assignment",
            [("course_id", "4"), ("meeting_id", "7")],
        ),
        ("validate-exam", [("id", "4"), ("deadline", "2025-12-01")]),
    ] {
        let pdf = b"%PDF-1.7\n";
        let response = app
            .post(format!("/api/{route}"))
            .form(
                fields
                    .into_iter()
                    .chain([("form_values[data][tipe]", "uji")])
                    .collect::<Vec<_>>(),
            )
            .attach(
                "attachment",
                Attachment::from_data(pdf.as_slice(), "file.pdf"),
            )
            .await;
        response.assert_ok();
        assert_eq!(
            response.json(),
            json!({"values":{"data[tipe]":"uji"},"size":pdf.len()})
        );
        let response = app
            .post(format!("/api/{route}"))
            .form(fields)
            .attach("attachment", Attachment::from_data("not a pdf", "file.pdf"))
            .await;
        response.assert_status(422);
        assert!(response.json()["errors"]["attachment"].is_array());
    }
    let errors = invalid::<SipandaiAssignmentUploadRequest>(
        json!({"course_id":4,"attachment":"text"}),
        &RequestContext::default(),
    );
    assert_eq!(
        errors.errors["id"],
        ["Parameter id atau meeting_id wajib diisi."]
    );
    assert_eq!(
        errors.errors["pertemuan"],
        ["Parameter pertemuan wajib diisi jika meeting_id tidak dikirim."]
    );
}

#[laravel::test(app = upload_app)]
async fn notebook_upload_applies_reader_after_base_validation(app: Application) {
    let response = app
        .post("/api/validate-source")
        .form([("type", "upload")])
        .attach(
            "file",
            Attachment::from_data(b"%PDF-1.7\n".as_slice(), "file.pdf"),
        )
        .await;
    response.assert_status(422);
    assert_eq!(
        response.json()["errors"]["file"],
        json!(["Model tidak dapat membaca berkas."])
    );
}

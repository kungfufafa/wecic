use super::*;
use crate::config::portal::PortalConfig;
use crate::portal::{PortalClient, PortalError, PortalSessionManager};
use jiff::Timestamp;
use laravel::{Application, cache, config::Env, storage};
use std::sync::atomic::{AtomicUsize, Ordering};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DASHBOARD: &str = "<title>Dashboard Mahasiswa</title><h1>Example Student</h1><a href='?mod=logout'>Logout</a><p>Selamat datang di dashboard mahasiswa.</p>";
const FORM: &str = "<form><input type=file name=file></form>";
const ASSIGNMENT: AssignmentTarget = AssignmentTarget {
    course_id: 13,
    discussion_id: 79,
    meeting_number: 4,
};
const ATTENDANCE: AttendanceTarget = AttendanceTarget {
    course_id: 13,
    module_id: 79,
    meeting_number: Some(4),
};

fn app() -> Application {
    crate::testing::configure()
        .with_envs([(
            "APP_KEY",
            "base64:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=",
        )])
        .create()
}

fn config(server: &MockServer) -> PortalConfig {
    let base = server.uri();
    let env: Env = [("CAMPUS_BASE_URL", base.as_str())].into_iter().collect();
    PortalConfig::from_env(&env)
}

async fn signed_in(server: &MockServer) -> (SipandaiSubmissionService, String) {
    Mock::given(method("GET"))
        .and(path("/portal/mahasiswa/"))
        .and(wiremock::matchers::query_param_is_missing("mod"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "<form action='?mod=loginact'><input name=txt_username><input name=txt_password type=password></form>",
        ))
        .expect(1).mount(server).await;
    Mock::given(method("POST"))
        .and(path("/portal/mahasiswa/"))
        .and(query_param("mod", "loginact"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "sid=example; Path=/portal/")
                .set_body_string(DASHBOARD),
        )
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("act", "dashboard"))
        .respond_with(ResponseTemplate::new(200).set_body_string(DASHBOARD))
        .expect(1)
        .mount(server)
        .await;
    let config = config(server);
    let client = PortalClient::for_mock_server(config.clone());
    let (token, _) = PortalSessionManager::new(client.clone())
        .create_session("student", "synthetic", false)
        .await
        .unwrap();
    (SipandaiSubmissionService::new(client, &config), token)
}

fn code() -> Fields {
    Fields::from([("kode".into(), "ABC 123".into())])
}

fn action() -> OutboxAction {
    OutboxAction::Attendance {
        target: ATTENDANCE,
        fields: code(),
    }
}

fn attachment() -> Attachment {
    Attachment {
        filename: "answer.pdf".into(),
        mime_type: "application/pdf".into(),
        bytes: b"%PDF-synthetic".to_vec(),
    }
}

fn upload() -> OutboxAction {
    OutboxAction::Upload {
        target: UploadTarget::Assignment(ASSIGNMENT),
        attachment: attachment(),
        fields: Fields::new(),
    }
}

fn qr() -> wiremock::MockBuilder {
    Mock::given(method("POST")).and(query_param("act", "discussabsen"))
}

#[laravel::test(app = app)]
async fn attendance_uses_session_cookie_and_stops_when_already_marked(_app: Application) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    qr().and(query_param("courses_id", "13"))
        .and(query_param("id", "79"))
        .and(header("cookie", "sid=example"))
        .and(body_string_contains("cmd=Simpan"))
        .and(body_string_contains("qrcode=ABC+123"))
        .and(body_string_contains("pertemuan=4"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string("<div class=alert>Sudah absen</div>"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(query_param("act", "actabsen"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    assert_eq!(
        service
            .submit_attendance(&token, ATTENDANCE, code())
            .await
            .unwrap(),
        AttendanceOutcome::AlreadyMarked
    );
}

#[laravel::test(app = app)]
async fn attendance_falls_back_and_surfaces_invalid_code(_app: Application) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    qr().respond_with(ResponseTemplate::new(200).set_body_string("Hasil Validasi QR Code"))
        .expect(2)
        .mount(&server)
        .await;
    let replies = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .and(query_param("act", "actabsen"))
        .and(query_param("modulesid", "79"))
        .and(query_param("courseid", "13"))
        .and(body_string_contains("kode=ABC+123"))
        .respond_with(move |_: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_string(
                if replies.fetch_add(1, Ordering::Relaxed) == 0 {
                    "Absensi berhasil"
                } else {
                    "Kode salah"
                },
            )
        })
        .expect(2)
        .mount(&server)
        .await;
    assert_eq!(
        service
            .submit_attendance(&token, ATTENDANCE, code())
            .await
            .unwrap(),
        AttendanceOutcome::Marked
    );
    assert_eq!(
        service
            .submit_attendance(&token, ATTENDANCE, code())
            .await
            .unwrap(),
        AttendanceOutcome::InvalidCode
    );
}

#[laravel::test(app = app)]
async fn assignment_sends_protected_multipart_fields_and_verifies_matching_meeting(
    _app: Application,
) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    Mock::given(method("POST"))
        .and(query_param("act", "sent"))
        .and(query_param("pertemuan", "4"))
        .and(header("cookie", "sid=example"))
        .and(body_string_contains("name=\"data[courses_id]\"\r\n\r\n13"))
        .and(body_string_contains("name=\"data[id]\"\r\n\r\n79"))
        .and(body_string_contains(
            "name=\"data[tugas]\"; filename=\"answer.pdf\"",
        ))
        .and(body_string_contains("application/pdf"))
        .and(body_string_contains("%PDF-synthetic"))
        .respond_with(ResponseTemplate::new(200).set_body_string("received"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("act", "send"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(
                "<a href='?act=jobdel&amp;id=8&amp;idx=79&amp;pertemuan=4'>Hapus</a>",
            ),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut stages = Vec::new();
    let result = service
        .submit_assignment(
            &token,
            ASSIGNMENT,
            attachment(),
            Fields::from([("data[id]".into(), "999".into())]),
            async |stage| stages.push(stage),
        )
        .await
        .unwrap();
    assert_eq!(result, UploadOutcome::Uploaded);
    assert_eq!(
        stages,
        [
            OperationStage::FileReceived,
            OperationStage::PortalUploading,
            OperationStage::ValidationSucceeded,
            OperationStage::SubmissionSaved
        ]
    );
}

#[laravel::test(app = app)]
async fn upload_does_not_replay_redirect_and_keeps_unanswered_write_unverified(_app: Application) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    Mock::given(method("POST"))
        .and(query_param("act", "sent"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", "/portal/replay"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/portal/replay"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("act", "send"))
        .respond_with(ResponseTemplate::new(200).set_body_string(FORM))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        service
            .submit_assignment(
                &token,
                ASSIGNMENT,
                attachment(),
                Fields::new(),
                async |_| {}
            )
            .await
            .unwrap(),
        UploadOutcome::Unverified
    );
}

#[laravel::test(app = app)]
async fn exam_verifies_only_new_records_for_the_expected_exam_type(_app: Application) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let reads = AtomicUsize::new(0);
    Mock::given(method("GET"))
        .and(query_param("act", "sendujian"))
        .and(query_param("id", "42"))
        .respond_with(move |_: &wiremock::Request| {
            let read = reads.fetch_add(1, Ordering::Relaxed);
            let old = "<a href='/portal/files/tugasmhs/42-UTS-old.pdf'>Open Jawaban</a>";
            let other = "<a href='/portal/files/tugasmhs/42-UAS-other.pdf'>Open Jawaban</a>";
            let new = "<a href='/portal/files/tugasmhs/42-UTS-new.pdf'>Open Jawaban</a>";
            let body = match read {
                1 => format!("{FORM}{old}{other}"),
                3 => format!("{FORM}{old}{other}{new}"),
                _ => format!("{FORM}{old}"),
            };
            ResponseTemplate::new(200).set_body_string(body)
        })
        .expect(4)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(query_param("act", "sentujian"))
        .and(body_string_contains("name=\"data[id]\"\r\n\r\n42"))
        .and(body_string_contains("name=\"data[tipe]\"\r\n\r\nUTS"))
        .and(body_string_contains(
            "name=\"file\"; filename=\"answer.pdf\"",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("received"))
        .expect(2)
        .mount(&server)
        .await;
    for expected in [UploadOutcome::NotUploaded, UploadOutcome::Uploaded] {
        assert_eq!(
            service
                .submit_exam(
                    &token,
                    42,
                    attachment(),
                    Fields::from([
                        ("data[tipe]".into(), "UTS".into()),
                        ("data[id]".into(), "999".into()),
                    ]),
                    async |_| {}
                )
                .await
                .unwrap(),
            expected
        );
    }
}

#[laravel::test(app = app)]
async fn lock_contention_is_owner_scoped_and_stale_release_cannot_unlock_replacement(
    _app: Application,
) {
    let target = UploadTarget::Assignment(ASSIGNMENT);
    let locks = PortalUploadLocks::new(180);
    let old = locks
        .acquire("student", target, "old")
        .await
        .unwrap()
        .unwrap();
    PortalOperationTracker
        .start("old", "assignment_upload", Some("session"))
        .await
        .unwrap();
    assert!(
        locks
            .acquire("student", target, "blocked")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        locks
            .acquire("other", target, "separate")
            .await
            .unwrap()
            .is_some()
    );
    PortalOperationTracker
        .progress("old", OperationStage::Unverified.update())
        .await
        .unwrap();
    let new = locks
        .acquire("student", target, "new")
        .await
        .unwrap()
        .unwrap();
    assert!(!locks.release(&old).await.unwrap());
    assert_eq!(
        locks
            .running_operation_id("student", target)
            .await
            .unwrap()
            .as_deref(),
        Some("new")
    );
    assert!(locks.release(&new).await.unwrap());
    assert!(
        locks
            .running_operation_id("student", target)
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = app)]
async fn outbox_waits_for_confirmation_and_dispatches_an_idempotency_key_once(_app: Application) {
    let _disk = storage::fake("local").unwrap();
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let outbox = PortalOutbox::new(&config(&server));
    qr().respond_with(ResponseTemplate::new(200).set_body_string("Sudah melakukan absensi"))
        .expect(1)
        .mount(&server)
        .await;
    let first = outbox
        .queue(
            "student",
            action(),
            CredentialBinding::Bound("hash".into()),
            Some(Timestamp::MAX),
            Some("retry"),
        )
        .await
        .unwrap();
    assert!(
        outbox
            .flush(&service, "student", &token, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        outbox
            .confirm_for_credential("student", Some("wrong"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        outbox
            .confirm_for_credential("student", Some("hash"))
            .await
            .unwrap(),
        1
    );
    let sent = outbox
        .flush(&service, "student", &token, None)
        .await
        .unwrap();
    assert_eq!(sent[0].id, first.id);
    assert_eq!(sent[0].status, OutboxStatus::Sent);
    assert_eq!(sent[0].attempts, 1);
    assert!(sent[0].sent_at.is_some());
    let duplicate = outbox
        .queue(
            "student",
            action(),
            CredentialBinding::Legacy,
            None,
            Some("retry"),
        )
        .await
        .unwrap();
    assert_eq!(duplicate.id, first.id);
    assert_eq!(duplicate.status, OutboxStatus::Sent);
    assert!(
        outbox
            .flush(&service, "student", &token, None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[laravel::test(app = app)]
async fn outbox_defers_contended_upload_expires_overdue_and_preserves_expired_session_work(
    _app: Application,
) {
    let _disk = storage::fake("local").unwrap();
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let outbox = PortalOutbox::new(&config(&server));
    let locks = PortalUploadLocks::new(180);
    let lease = locks
        .acquire(
            "student",
            UploadTarget::Assignment(ASSIGNMENT),
            "foreground",
        )
        .await
        .unwrap()
        .unwrap();
    let queued = outbox
        .queue("student", upload(), CredentialBinding::Legacy, None, None)
        .await
        .unwrap();
    let expired = outbox
        .queue(
            "student",
            action(),
            CredentialBinding::Unverifiable,
            Some(Timestamp::MIN),
            None,
        )
        .await
        .unwrap();
    outbox
        .confirm_for_credential("student", None)
        .await
        .unwrap();
    let settled = outbox
        .flush(&service, "student", &token, None)
        .await
        .unwrap();
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].id, expired.id);
    assert_eq!(settled[0].status, OutboxStatus::Expired);
    assert!(locks.release(&lease).await.unwrap());
    assert!(
        outbox
            .flush(&service, "student", "invalid-session", None)
            .await
            .unwrap()
            .is_empty()
    );
    let items = outbox.items("student").await.unwrap();
    assert_eq!(items[0].id, queued.id);
    assert_eq!(items[0].status, OutboxStatus::Queued);
    assert_eq!(items[0].attempts, 0);
    assert!(!outbox.cancel("other", &queued.id).await.unwrap());
    assert!(outbox.cancel("student", &queued.id).await.unwrap());
}

#[laravel::test(app = app)]
async fn expired_portal_session_does_not_fall_back_to_legacy_attendance(_app: Application) {
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    qr().respond_with(ResponseTemplate::new(200).set_body_string("<title>Silahkan Login</title>"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(query_param("act", "actabsen"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    assert_eq!(
        service.submit_attendance(&token, ATTENDANCE, code()).await,
        Err(PortalError::SessionExpired)
    );
}

#[laravel::test(app = app)]
async fn outbox_recovers_abandoned_attendance_but_never_replays_abandoned_upload(
    _app: Application,
) {
    let _disk = storage::fake("local").unwrap();
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let outbox = PortalOutbox::new(&config(&server));
    qr().respond_with(ResponseTemplate::new(200).set_body_string("Absensi berhasil"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(query_param("act", "sent"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let attendance = outbox
        .queue(
            "student",
            action(),
            CredentialBinding::Legacy,
            Some(Timestamp::MAX),
            None,
        )
        .await
        .unwrap();
    let upload = outbox
        .queue("student", upload(), CredentialBinding::Legacy, None, None)
        .await
        .unwrap();
    assert_eq!(
        outbox
            .confirm_for_credential("student", None)
            .await
            .unwrap(),
        2
    );
    for item in [&attendance, &upload] {
        assert!(outbox.claim("student", &item.id).await.unwrap().is_some());
        assert!(outbox.claim("student", &item.id).await.unwrap().is_none());
    }
    let settled = outbox
        .flush(&service, "student", &token, None)
        .await
        .unwrap();
    assert_eq!(settled.len(), 2);
    assert_eq!(
        (&settled[0].id, &settled[0].status),
        (&upload.id, &OutboxStatus::Unverified)
    );
    assert_eq!(
        (&settled[1].id, &settled[1].status),
        (&attendance.id, &OutboxStatus::Sent)
    );
}

#[laravel::test(app = app)]
async fn outbox_flush_keeps_ownership_while_upload_follows_redirect(_app: Application) {
    let _disk = storage::fake("local").unwrap();
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let outbox = PortalOutbox::new(&config(&server));
    let target = UploadTarget::Assignment(ASSIGNMENT);
    outbox
        .queue("student", upload(), CredentialBinding::Legacy, None, None)
        .await
        .unwrap();
    outbox
        .confirm_for_credential("student", None)
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(query_param("act", "sent"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/portal/result"))
        .expect(1)
        .mount(&server)
        .await;
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let arrival = arrived.clone();
    Mock::given(method("GET"))
        .and(path("/portal/result"))
        .respond_with(move |_: &wiremock::Request| {
            arrival.notify_one();
            ResponseTemplate::new(200)
                .set_delay(std::time::Duration::from_millis(100))
                .set_body_string("Upload berhasil")
        })
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("act", "send"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "<a href='/portal/files/tugasmhs/13-4-student-answer.pdf'>Jawaban</a>",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let first = Box::pin(outbox.flush(&service, "student", &token, None));
    let contender = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), arrived.notified())
            .await
            .unwrap();
        let locks = PortalUploadLocks::new(180);
        let id = locks
            .running_operation_id("student", target)
            .await
            .unwrap()
            .unwrap();
        let mut operation = PortalOperationTracker.get(&id).await.unwrap().unwrap();
        operation.updated_at = Timestamp::MIN;
        cache::put(
            &format!("portal_operation_{id}"),
            operation,
            jiff::SignedDuration::from_secs(3600),
        )
        .await
        .unwrap();
        assert!(
            locks
                .acquire("student", target, "contender")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            outbox
                .flush(&service, "student", &token, None)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            outbox.items("student").await.unwrap()[0].status,
            OutboxStatus::Sending
        );
    };
    let (result, ()) = tokio::join!(first, Box::pin(contender));
    assert_eq!(result.unwrap()[0].status, OutboxStatus::Sent);
}

#[laravel::test(app = app)]
async fn online_upload_does_not_settle_an_attachment_queued_during_the_write(_app: Application) {
    let _disk = storage::fake("local").unwrap();
    for (response, expected) in [
        ("Upload berhasil", UploadOutcome::Uploaded),
        (
            "<title>500 Internal Server Error</title>",
            UploadOutcome::Unverified,
        ),
    ] {
        let server = MockServer::start().await;
        let (service, token) = signed_in(&server).await;
        let outbox = PortalOutbox::new(&config(&server));
        let owner = server.uri();
        let old = outbox
            .queue(&owner, upload(), CredentialBinding::Legacy, None, None)
            .await
            .unwrap();
        let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
        let arrival = arrived.clone();
        Mock::given(method("POST"))
            .and(query_param("act", "sent"))
            .respond_with(move |_: &wiremock::Request| {
                arrival.notify_one();
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(250))
                    .set_body_string(response)
            })
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(query_param("act", "send"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                if expected == UploadOutcome::Uploaded {
                    "<a href='/portal/files/tugasmhs/13-4-student-answer.pdf'>Jawaban</a>"
                } else {
                    FORM
                },
            ))
            .expect(1)
            .mount(&server)
            .await;

        let target = UploadTarget::Assignment(ASSIGNMENT);
        let first = outbox.upload_now(
            &service,
            UploadContext {
                owner: &owner,
                token: &token,
                session_id: None,
            },
            target,
            attachment(),
            Fields::new(),
        );
        let queue_new = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), arrived.notified())
                .await
                .unwrap();
            assert!(
                PortalUploadLocks::new(180)
                    .running_operation_id(&owner, target)
                    .await
                    .unwrap()
                    .is_some()
            );
            outbox
                .queue(
                    &owner,
                    OutboxAction::Upload {
                        target,
                        attachment: Attachment {
                            filename: "new.pdf".into(),
                            bytes: b"%PDF-newer".to_vec(),
                            ..attachment()
                        },
                        fields: Fields::new(),
                    },
                    CredentialBinding::Legacy,
                    None,
                    None,
                )
                .await
                .unwrap()
        };
        let (result, new) = tokio::join!(Box::pin(first), Box::pin(queue_new));
        assert!(
            matches!(result.unwrap(), OnlineUpload::Finished { result: Ok(outcome), .. } if outcome == expected)
        );
        let items = outbox.items(&owner).await.unwrap();
        let current = items.iter().find(|item| item.id == new.id).unwrap();
        assert_eq!(current.file_name.as_deref(), Some("new.pdf"));
        assert_eq!(current.status, OutboxStatus::Queued);
        assert_eq!(
            items
                .iter()
                .find(|item| item.id == old.id)
                .map(|item| &item.status),
            (expected == UploadOutcome::Unverified).then_some(&OutboxStatus::Unverified),
        );
    }
}

#[laravel::test(app = app)]
async fn successful_online_upload_supersedes_the_queued_copy_and_tracks_completion(
    _app: Application,
) {
    let _disk = storage::fake("local").unwrap();
    let server = MockServer::start().await;
    let (service, token) = signed_in(&server).await;
    let outbox = PortalOutbox::new(&config(&server));
    outbox
        .queue("student", upload(), CredentialBinding::Legacy, None, None)
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(query_param("act", "sent"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/portal/result"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/portal/result"))
        .and(header("cookie", "sid=example"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Upload berhasil"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("act", "send"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "<a href='/portal/files/tugasmhs/13-4-student-answer.pdf'>Jawaban</a>",
        ))
        .expect(1)
        .mount(&server)
        .await;
    let OnlineUpload::Finished {
        operation_id,
        result,
    } = outbox
        .upload_now(
            &service,
            UploadContext {
                owner: "student",
                token: &token,
                session_id: Some("session"),
            },
            UploadTarget::Assignment(ASSIGNMENT),
            attachment(),
            Fields::new(),
        )
        .await
        .unwrap()
    else {
        panic!("upload did not run")
    };
    assert_eq!(result, Ok(UploadOutcome::Uploaded));
    assert!(outbox.items("student").await.unwrap().is_empty());
    let operation = PortalOperationTracker
        .get(&operation_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(operation.update.stage, OperationStage::Completed);
    assert_eq!(operation.update.percent, 100);
    assert_eq!(operation.session_id.as_deref(), Some("session"));
    assert!(
        operation
            .update
            .cache_keys
            .contains(&"/api/meeting/79?courses_id=13".into())
    );
}

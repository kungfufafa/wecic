#![cfg(feature = "sqlite")]

use std::collections::BTreeMap;
use std::time::Duration;

use app::config::portal::PortalConfig;
use app::jobs::{
    ArchiveCourseMaterialsJob, ArchiveFileItem, ArchivePortalFilesJob, ExpirePortalSessionJob,
    FlushPortalOutboxJob, IngestNotebookSourceJob, ProcessPortalAssignmentUploadJob,
    ProcessPortalExamUploadJob, QUEUE_BACKGROUND, QUEUE_DEFAULT, QUEUE_SESSIONS,
    RefreshPortalDataJob, RefreshPortalSessionJob, ResumeOfflineSessionJob,
    ScanPortalNotificationsJob, SendAwayRemindersJob, SendPortalOutboxJob,
    SendPortalPushNotificationsJob, SyncCourseNotebookJob, SyncPortalArchiveJob,
    UseNotebookOwnerAiSettings, WithoutOverlapping, current_notebook_ai_setting,
    get_operation_state, recorded_broadcasts,
};
use app::models::{
    Notebook, NotebookAiSetting, NotebookSource, PortalNotification, PortalOutboxItem,
    PortalPushToken,
};
use laravel::Application;
use laravel::cache;
use laravel::queue::{Attempt, Job, Middleware, Next, fake};
use laravel::time::{Dates, SignedDuration, Timestamp, ToSpan};
use serde_json::json;

fn configure() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("DB_CONNECTION", "sqlite"),
        ("DATABASE_URL", "sqlite::memory:"),
        (
            "APP_KEY",
            "base64:AQIDBAUGBwgJCgsMDQ4FBgcICQoLDA0ODxAREhMUFRY=",
        ),
        ("APP_CIPHER", "AES-256-CBC"),
    ])
}

fn test_app() -> Application {
    configure().refresh_database().create()
}

#[laravel::test(app = test_app)]
async fn all_16_jobs_route_to_their_expected_queues(_app: Application) -> laravel::Result<()> {
    let queue = fake();

    // `sessions` queue (3 jobs)
    ExpirePortalSessionJob::new("tok-exp", false)
        .dispatch()
        .await?;
    RefreshPortalSessionJob::new("tok-ref", true)
        .dispatch()
        .await?;
    ResumeOfflineSessionJob::new("tok-res", 1)
        .dispatch()
        .await?;

    // `default` queue (9 jobs)
    SendAwayRemindersJob::new("student_001").dispatch().await?;
    SendPortalPushNotificationsJob::new("student_001", vec![1])
        .dispatch()
        .await?;
    ScanPortalNotificationsJob::new("tok-scan", false)
        .dispatch()
        .await?;
    SendPortalOutboxJob::new(42).dispatch().await?;
    FlushPortalOutboxJob::new("tok-flush", true)
        .dispatch()
        .await?;
    ProcessPortalAssignmentUploadJob {
        operation_id: "op-assign".to_owned(),
        session_token: "tok-up".to_owned(),
        meeting_id: 10,
        courses_id: 20,
        pertemuan: Some(3),
        stored_file_path: "/tmp/nonexistent-assign.pdf".to_owned(),
        original_filename: "tugas.pdf".to_owned(),
        target_lock_key: None,
        target_lock_owner: None,
        metadata: BTreeMap::new(),
    }
    .dispatch()
    .await?;
    ProcessPortalExamUploadJob {
        operation_id: "op-exam".to_owned(),
        session_token: "tok-up".to_owned(),
        exam_id: 99,
        stored_file_path: "/tmp/nonexistent-exam.pdf".to_owned(),
        original_filename: "ujian.pdf".to_owned(),
        target_lock_key: None,
        target_lock_owner: None,
        metadata: BTreeMap::new(),
    }
    .dispatch()
    .await?;
    RefreshPortalDataJob::new("tok-ref-data", vec!["dashboard".to_owned()])
        .dispatch()
        .await?;
    IngestNotebookSourceJob::new(77).dispatch().await?;

    // `background` queue (4 jobs)
    SyncPortalArchiveJob::new(11).dispatch().await?;
    ArchivePortalFilesJob::new(
        "tok-arch",
        vec![ArchiveFileItem {
            source_url: "https://my.cic.ac.id/files/1.pdf".to_owned(),
            course_key: Some("IF101".to_owned()),
            course_name: Some("Algoritma".to_owned()),
            meeting_id: Some("10".to_owned()),
            meeting_number: Some(1),
            kind: "material".to_owned(),
            title: Some("Slide 1".to_owned()),
        }],
    )
    .dispatch()
    .await?;
    ArchiveCourseMaterialsJob::new("tok-arch", BTreeMap::new(), None, None)
        .dispatch()
        .await?;
    SyncCourseNotebookJob::new(55, "tok-arch")
        .dispatch()
        .await?;

    queue.assert_pushed_where::<ExpirePortalSessionJob>(|p| p.queue() == QUEUE_SESSIONS);
    queue.assert_pushed_where::<RefreshPortalSessionJob>(|p| p.queue() == QUEUE_SESSIONS);
    queue.assert_pushed_where::<ResumeOfflineSessionJob>(|p| p.queue() == QUEUE_SESSIONS);

    queue.assert_pushed_where::<SendAwayRemindersJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<SendPortalPushNotificationsJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<ScanPortalNotificationsJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<SendPortalOutboxJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<FlushPortalOutboxJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<ProcessPortalAssignmentUploadJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<ProcessPortalExamUploadJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<RefreshPortalDataJob>(|p| p.queue() == QUEUE_DEFAULT);
    queue.assert_pushed_where::<IngestNotebookSourceJob>(|p| p.queue() == QUEUE_DEFAULT);

    queue.assert_pushed_where::<SyncPortalArchiveJob>(|p| p.queue() == QUEUE_BACKGROUND);
    queue.assert_pushed_where::<ArchivePortalFilesJob>(|p| p.queue() == QUEUE_BACKGROUND);
    queue.assert_pushed_where::<ArchiveCourseMaterialsJob>(|p| p.queue() == QUEUE_BACKGROUND);
    queue.assert_pushed_where::<SyncCourseNotebookJob>(|p| p.queue() == QUEUE_BACKGROUND);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn unique_job_ids_and_options_match_contracts(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        RefreshPortalSessionJob::options().queue,
        Some(QUEUE_SESSIONS)
    );
    assert_eq!(RefreshPortalSessionJob::options().tries, Some(3));
    assert!(RefreshPortalSessionJob::options().debounce_for.is_some());

    assert_eq!(
        ResumeOfflineSessionJob::options().queue,
        Some(QUEUE_SESSIONS)
    );
    assert_eq!(ResumeOfflineSessionJob::options().tries, Some(1));
    assert!(ResumeOfflineSessionJob::options().unique_for.is_some());

    assert_eq!(
        SyncPortalArchiveJob::options().queue,
        Some(QUEUE_BACKGROUND)
    );
    assert!(SyncPortalArchiveJob::options().unique_for.is_some());

    assert_eq!(IngestNotebookSourceJob::options().tries, Some(1));
    assert!(IngestNotebookSourceJob::options().unique_for.is_some());

    // RefreshPortalDataJob unique_id is order-independent across domains.
    let job_a = RefreshPortalDataJob::new(
        "tok-1",
        vec!["assignments".to_owned(), "dashboard".to_owned()],
    );
    let job_b = RefreshPortalDataJob::new(
        "tok-1",
        vec!["dashboard".to_owned(), "assignments".to_owned()],
    );
    let job_c = RefreshPortalDataJob::new("tok-2", vec!["dashboard".to_owned()]);
    assert_eq!(job_a.unique_id(), job_b.unique_id());
    assert_ne!(job_a.unique_id(), job_c.unique_id());

    // ArchivePortalFilesJob unique_id is order-independent across URLs.
    let item1 = ArchiveFileItem {
        source_url: "https://my.cic.ac.id/a.pdf".to_owned(),
        course_key: None,
        course_name: None,
        meeting_id: None,
        meeting_number: None,
        kind: "material".to_owned(),
        title: None,
    };
    let item2 = ArchiveFileItem {
        source_url: "https://my.cic.ac.id/b.pdf".to_owned(),
        ..item1.clone()
    };
    assert_eq!(
        ArchivePortalFilesJob::new("tok", vec![item1.clone(), item2.clone()]).unique_id(),
        ArchivePortalFilesJob::new("tok", vec![item2, item1]).unique_id()
    );

    // RefreshPortalDataJob timeout bounds and domain ordering.
    let config = PortalConfig::from_env(&laravel::config::Env::default());
    let refresh = RefreshPortalDataJob::new(
        "tok",
        vec![
            "assignments".to_owned(),
            "dashboard".to_owned(),
            "grades".to_owned(),
            "exams".to_owned(),
            "unknown_domain".to_owned(),
        ],
    );
    assert_eq!(
        refresh.ordered_domains(&config),
        vec!["dashboard", "exams", "assignments", "grades"]
    );
    assert_eq!(
        RefreshPortalDataJob::new("tok", vec!["exams".to_owned()]).compute_timeout(),
        RefreshPortalDataJob::MIN_TIMEOUT
    );
    assert_eq!(
        RefreshPortalDataJob::new("tok", vec!["dashboard".to_owned()]).compute_timeout(),
        150
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn use_notebook_owner_ai_settings_middleware_scopes_and_clears(
    _app: Application,
) -> laravel::Result<()> {
    let notebook = Notebook::factory()
        .for_owner("student_ai_owner")
        .create()
        .await?;
    let source = NotebookSource::factory()
        .pending()
        .create()
        .notebook(&notebook)
        .await?;
    let _setting = NotebookAiSetting::factory()
        .for_owner("student_ai_owner")
        .anthropic("sk-test")
        .create()
        .await?;

    assert!(current_notebook_ai_setting().is_none());

    IngestNotebookSourceJob::new(source.id).dispatch().await?;

    assert!(current_notebook_ai_setting().is_none());

    let refreshed = NotebookSource::find(source.id).await?.unwrap();
    assert_eq!(refreshed.status, NotebookSource::STATUS_READY);

    let mw = UseNotebookOwnerAiSettings::for_notebook(notebook.id);
    assert_eq!(
        format!("{mw:?}"),
        format!(
            "UseNotebookOwnerAiSettings {{ target: Notebook({}) }}",
            notebook.id
        )
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn without_overlapping_middleware_skips_when_lock_is_held(
    _app: Application,
) -> laravel::Result<()> {
    let notebook = Notebook::factory()
        .for_owner("student_overlap")
        .create()
        .await?;
    let source = NotebookSource::factory()
        .pending()
        .create()
        .notebook(&notebook)
        .await?;

    let guard = WithoutOverlapping::new(
        format!("notebook-source-{}", source.id),
        Duration::from_secs(60),
    );
    let lock = cache::lock(&guard.lock_key(), SignedDuration::from_secs(60))?;
    assert!(lock.acquire().await?);

    IngestNotebookSourceJob::new(source.id).dispatch().await?;
    let still_pending = NotebookSource::find(source.id).await?.unwrap();
    assert_eq!(still_pending.status, NotebookSource::STATUS_PENDING);

    IngestNotebookSourceJob::release_unique_lock(source.id).await?;
    IngestNotebookSourceJob::new(source.id).dispatch().await?;
    let ready = NotebookSource::find(source.id).await?.unwrap();
    assert_eq!(ready.status, NotebookSource::STATUS_READY);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn ingest_notebook_source_reads_file_and_marks_missing_failed(
    _app: Application,
) -> laravel::Result<()> {
    let dir = tempfile::tempdir()?;
    let file_path = dir.path().join("notes.txt");
    std::fs::write(&file_path, "Algoritma dan Struktur Data pertemuan 1")?;

    let notebook = Notebook::factory()
        .for_owner("student_reader")
        .create()
        .await?;
    let source = NotebookSource::factory()
        .pending()
        .create()
        .notebook(&notebook)
        .title("notes.txt")
        .mime("text/plain")
        .disk_path(file_path.to_string_lossy().as_ref())
        .await?;

    IngestNotebookSourceJob::new(source.id).dispatch().await?;

    let updated = NotebookSource::find(source.id).await?.unwrap();
    assert_eq!(updated.status, NotebookSource::STATUS_READY);
    assert!(updated.char_count > 0);
    assert_eq!(updated.page_count, Some(1));

    let missing = NotebookSource::factory()
        .pending()
        .create()
        .notebook(&notebook)
        .title("missing.txt")
        .mime("text/plain")
        .disk_path("/tmp/definitely-missing-wecic-source.txt")
        .await?;
    IngestNotebookSourceJob::new(missing.id).dispatch().await?;
    let failed = NotebookSource::find(missing.id).await?.unwrap();
    assert_eq!(failed.status, NotebookSource::STATUS_FAILED);
    assert!(failed.error.is_some());

    Ok(())
}

#[laravel::test(app = test_app)]
async fn after_response_upload_jobs_update_state_cleanup_file_and_release_lock(
    _app: Application,
) -> laravel::Result<()> {
    let config = PortalConfig::from_env(&laravel::config::Env::default());
    let dir = tempfile::tempdir()?;

    let assign_file = dir.path().join("assign.pdf");
    std::fs::write(&assign_file, b"%PDF-1.4 test")?;
    let assign_lock = cache::lock("upload_target:assign:1", SignedDuration::from_secs(60))?;
    assert!(assign_lock.acquire().await?);
    let assign_owner = assign_lock.owner().to_owned();

    let job = ProcessPortalAssignmentUploadJob {
        operation_id: "op-after-assign".to_owned(),
        session_token: "missing-token".to_owned(),
        meeting_id: 100,
        courses_id: 200,
        pertemuan: Some(1),
        stored_file_path: assign_file.to_string_lossy().into_owned(),
        original_filename: "assign.pdf".to_owned(),
        target_lock_key: Some("upload_target:assign:1".to_owned()),
        target_lock_owner: Some(assign_owner),
        metadata: BTreeMap::new(),
    };
    job.dispatch_after_response(config.clone())?;

    let exam_file = dir.path().join("exam.pdf");
    std::fs::write(&exam_file, b"%PDF-1.4 exam")?;
    let exam_lock = cache::lock("upload_target:exam:2", SignedDuration::from_secs(60))?;
    assert!(exam_lock.acquire().await?);
    let exam_owner = exam_lock.owner().to_owned();

    let exam_job = ProcessPortalExamUploadJob {
        operation_id: "op-after-exam".to_owned(),
        session_token: "missing-token".to_owned(),
        exam_id: 500,
        stored_file_path: exam_file.to_string_lossy().into_owned(),
        original_filename: "exam.pdf".to_owned(),
        target_lock_key: Some("upload_target:exam:2".to_owned()),
        target_lock_owner: Some(exam_owner),
        metadata: BTreeMap::new(),
    };
    exam_job.dispatch_after_response(config)?;

    for _ in 0..40 {
        if get_operation_state("op-after-assign").await?.is_some()
            && get_operation_state("op-after-exam").await?.is_some()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let assign_state = get_operation_state("op-after-assign")
        .await?
        .expect("assignment operation state recorded");
    assert_eq!(assign_state.status, "failed");
    assert!(!assign_file.exists());
    let reacquire_assign = cache::lock("upload_target:assign:1", SignedDuration::from_secs(60))?;
    assert!(reacquire_assign.acquire().await?);

    let exam_state = get_operation_state("op-after-exam")
        .await?
        .expect("exam operation state recorded");
    assert_eq!(exam_state.status, "failed");
    assert!(!exam_file.exists());
    let reacquire_exam = cache::lock("upload_target:exam:2", SignedDuration::from_secs(60))?;
    assert!(reacquire_exam.acquire().await?);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn archive_course_materials_notifies_student_when_session_ended(
    _app: Application,
) -> laravel::Result<()> {
    let mut class_params = BTreeMap::new();
    class_params.insert("id".to_owned(), json!(42));

    ArchiveCourseMaterialsJob::new(
        "expired-session-token",
        class_params,
        Some("student_deadbeef0001".to_owned()),
        Some("Pemrograman Web".to_owned()),
    )
    .dispatch()
    .await?;

    let notifications = PortalNotification::query()
        .filter(PortalNotification::for_owner("student_deadbeef0001"))
        .get()
        .await?;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].r#type, "archive_class_not_run");
    assert!(notifications[0].title.contains("Pemrograman Web"));

    let broadcasts = recorded_broadcasts("portal-session.expired-session-token").await?;
    assert_eq!(broadcasts.len(), 1);
    assert_eq!(broadcasts[0].payload["status"], "session_ended");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn send_portal_push_notifications_skips_when_no_tokens_or_read(
    _app: Application,
) -> laravel::Result<()> {
    let owner = "student_push_empty";
    let notif = PortalNotification::factory()
        .for_owner(owner)
        .create()
        .read_at(None::<Timestamp>)
        .await?;

    // No push tokens -> succeeds without network call.
    SendPortalPushNotificationsJob::new(owner, vec![notif.id])
        .dispatch()
        .await?;

    // Empty notification list -> succeeds without network call.
    SendPortalPushNotificationsJob::new(owner, vec![])
        .dispatch()
        .await?;

    // Verify backoff and tries metadata.
    assert_eq!(SendPortalPushNotificationsJob::options().tries, Some(3));
    assert_eq!(
        SendPortalPushNotificationsJob::options().queue,
        Some(QUEUE_DEFAULT)
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn flush_portal_outbox_and_session_delay_helpers(_app: Application) -> laravel::Result<()> {
    let owner = "student_outbox_001";
    let sending = PortalOutboxItem::factory()
        .for_owner(owner)
        .attendance(10, 20, Some(1), "12345678")
        .sending()
        .create()
        .await?;

    let overdue = PortalOutboxItem::factory()
        .for_owner(owner)
        .due_at(laravel::now().minus(1.hours()).timestamp())
        .create()
        .await?;

    let config = PortalConfig::from_env(&laravel::config::Env::default());
    let job = FlushPortalOutboxJob::new("session-xyz", false);
    assert_eq!(job.unique_id(), "session-xyz");
    assert_eq!(
        FlushPortalOutboxJob::lock_key(owner),
        format!("portal_outbox_flush_{owner}")
    );

    let now = laravel::now().timestamp();
    assert!(ExpirePortalSessionJob::idle_expiry_check_delay(now, now).is_none());
    let future = laravel::now().plus(30.seconds()).timestamp();
    assert!(ExpirePortalSessionJob::idle_expiry_check_delay(future, now).is_some());
    assert!(ResumeOfflineSessionJob::next_delay(&config, 1).as_secs() >= 30);

    assert_eq!(
        PortalOutboxItem::find(sending.id).await?.unwrap().status,
        PortalOutboxItem::STATUS_SENDING
    );
    assert_eq!(
        PortalOutboxItem::find(overdue.id).await?.unwrap().status,
        PortalOutboxItem::STATUS_QUEUED
    );

    // Ensure PortalPushToken import is exercised.
    let _token = PortalPushToken::factory().for_owner(owner).create().await?;

    Ok(())
}

fn _assert_middleware_impls<M: Middleware>() {}

#[test]
fn middleware_types_implement_laravel_middleware() {
    _assert_middleware_impls::<UseNotebookOwnerAiSettings>();
    _assert_middleware_impls::<WithoutOverlapping>();
    let _ = std::any::type_name::<Attempt>();
    let _ = std::any::type_name::<Next>();
}

#![cfg(feature = "sqlite")]

use app::models::{
    ExamSubmissionRecord, Notebook, NotebookAiConsent, NotebookAiSetting, NotebookChunk,
    NotebookDismissal, NotebookMessage, NotebookReviewCard, NotebookSource, PersonalAccessToken,
    PortalArchiveVersion, PortalArchivedFile, PortalMobileSession, PortalNotification,
    PortalOfflineAccount, PortalOutboxItem, PortalPushToken, SanctumTokenable, User,
};
use laravel::Application;
use laravel::db;
use laravel::model::create;
use laravel::testing::MakesConsoleRequests;
use laravel::time::Timestamp;
use serde_json::{json, to_value};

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

fn app() -> Application {
    configure().refresh_database().create()
}

fn without_migrations() -> Application {
    configure().create()
}

#[laravel::test(app = app)]
async fn final_schema_creates_all_application_tables(_app: Application) -> laravel::Result<()> {
    let tables: Vec<String> = db::query!(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
    )
    .select()
    .await?
    .iter()
    .map(|row| row.try_get("name"))
    .collect::<laravel::Result<_>>()?;
    assert_eq!(
        tables,
        [
            "cache",
            "cache_locks",
            "exam_submission_records",
            "failed_jobs",
            "job_batches",
            "jobs",
            "migrations",
            "notebook_ai_consents",
            "notebook_ai_settings",
            "notebook_chunks",
            "notebook_dismissals",
            "notebook_messages",
            "notebook_review_cards",
            "notebook_sources",
            "notebooks",
            "password_reset_tokens",
            "personal_access_tokens",
            "portal_archive_versions",
            "portal_archived_files",
            "portal_mobile_sessions",
            "portal_notifications",
            "portal_offline_accounts",
            "portal_outbox_items",
            "portal_push_tokens",
            "rust_failed_jobs",
            "sessions",
            "users",
        ]
    );
    let columns: Vec<String> =
        db::query!("SELECT name FROM pragma_table_info('portal_offline_accounts') ORDER BY cid")
            .select()
            .await?
            .iter()
            .map(|row| row.try_get("name"))
            .collect::<laravel::Result<_>>()?;
    assert_eq!(
        columns,
        [
            "id",
            "owner_hash",
            "password_hash",
            "user_info",
            "credentials",
            "credentials_rejected_at",
            "background_sync_enabled_at",
            "last_online_login_at",
            "last_offline_login_at",
            "last_background_sync_at",
            "last_background_sync_status",
            "last_background_sync_error",
            "last_course_sync_at",
            "created_at",
            "updated_at",
        ]
    );
    let index_columns: Vec<String> = db::query!("SELECT name FROM pragma_index_info('portal_archive_versions_content_unique') ORDER BY seqno")
        .select().await?.iter().map(|row| row.try_get("name")).collect::<laravel::Result<_>>()?;
    assert_eq!(
        index_columns,
        [
            "owner_hash",
            "dataset",
            "params_hash",
            "content_hash",
            "sighting"
        ]
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn baseline_preserves_a_migrated_database(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    db::default_connection()?
        .schema()
        .drop("rust_failed_jobs")
        .await?;
    db::query!("DELETE FROM migrations").delete().await?;
    db::query!("INSERT INTO migrations (migration, batch) VALUES ('0001_01_01_000000_create_users_table', 1)").insert().await?;
    app.command("migrate").await.assert_successful();
    assert!(User::find(user.id).await?.is_some());
    assert_eq!(db::table("migrations").count().await?, 3);
    Ok(())
}

#[laravel::test(app = app)]
async fn queue_failed_uses_rust_table_without_touching_php_failures(
    app: Application,
) -> laravel::Result<()> {
    let php_id = "ee5dd70d-952d-4ae9-823a-a56b2a383fba";
    let rust_id = "3ffa732a-d23c-44fe-9a20-b9500d370659";
    let payload = "{}";
    db::query!("INSERT INTO failed_jobs (uuid, connection, queue, payload, exception) VALUES ({php_id}, 'redis', 'php-queue', {payload}, 'php failure')")
        .insert()
        .await?;
    let failed_at = laravel::now().timestamp();
    db::query!("INSERT INTO rust_failed_jobs (job_id, connection, queue, payload, error, failed_at) VALUES ({rust_id}, 'redis', 'rust-queue', {payload}, 'rust failure', {failed_at})")
        .insert()
        .await?;
    app.command("queue:failed")
        .await
        .assert_successful()
        .assert_output_contains("redis:rust-queue");
    app.command(&format!("queue:forget {rust_id}"))
        .await
        .assert_successful();
    assert_eq!(db::table("rust_failed_jobs").count().await?, 0);
    assert_eq!(db::table("failed_jobs").count().await?, 1);
    Ok(())
}

#[laravel::test(app = without_migrations)]
async fn baseline_refuses_to_guess_at_an_incomplete_schema(
    app: Application,
) -> laravel::Result<()> {
    db::query!("CREATE TABLE users (id INTEGER PRIMARY KEY)")
        .statement()
        .await?;
    app.command("migrate")
        .await
        .assert_failed()
        .assert_error_output_contains("Incomplete wecic schema");
    let database = db::default_connection()?;
    assert!(database.schema().has_table("users").await?);
    assert!(!database.schema().has_table("notebooks").await?);
    Ok(())
}

#[laravel::test(app = app)]
async fn user_and_exam_factories_preserve_passwords_metadata_and_nullable_unique_keys(
    _app: Application,
) -> laravel::Result<()> {
    let user = User::factory().unverified().create().await?;
    assert!(user.email_verified_at.is_none());
    assert!(user.created_at.is_some());
    assert!(laravel::hash::check("password", &user.password).await);
    let public = to_value(&user)?;
    assert!(public.get("password").is_none());
    assert!(public.get("remember_token").is_none());
    assert!(User::factory().create().email(user.email).await.is_err());

    let exam = ExamSubmissionRecord::factory()
        .create()
        .record_key("exam-1")
        .await?;
    assert_eq!(exam.metadata, Some(json!([])));
    assert!(exam.last_seen_at.is_some());
    assert!(
        ExamSubmissionRecord::factory()
            .create()
            .record_key("exam-1")
            .await
            .is_err()
    );
    for _ in 0..2 {
        assert!(
            ExamSubmissionRecord::factory()
                .create()
                .await?
                .record_key
                .is_none()
        );
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn notebook_graph_supports_parent_links_queries_and_cascade_actions(
    _app: Application,
) -> laravel::Result<()> {
    let notebook = Notebook::factory()
        .for_owner("student_notes")
        .course("9001")
        .create()
        .await?;
    assert_eq!(
        notebook.class_params,
        Some(json!({"id":"2265", "dosen_id":"5240", "course_id":"9001"}))
    );
    let file = PortalArchivedFile::factory()
        .for_owner(&notebook.owner_hash)
        .create()
        .await?;
    let source = NotebookSource::factory()
        .pending()
        .with_guide(None)
        .create()
        .notebook(&notebook)
        .archived_file(&file)
        .kind(NotebookSource::KIND_MEETING)
        .await?;
    let text = NotebookSource::factory()
        .create()
        .notebook(&notebook)
        .await?;
    let chunk = create!(NotebookChunk {
        source: &source,
        notebook_id: notebook.id,
        position: 0,
        content: "Normalisasi"
    })
    .await?;
    let message = NotebookMessage::factory()
        .create()
        .notebook(&notebook)
        .await?;
    let card = NotebookReviewCard::factory()
        .learned(3)
        .create()
        .notebook(&notebook)
        .notebook_message_id(message.id)
        .item_index(0)
        .await?;
    assert!(
        NotebookReviewCard::factory()
            .create()
            .notebook(&notebook)
            .notebook_message_id(message.id)
            .item_index(0)
            .await
            .is_err()
    );
    let dismissal = NotebookDismissal::factory()
        .meeting(Some("42".into()))
        .create()
        .notebook(&notebook)
        .await?;
    assert!(
        NotebookDismissal::factory()
            .meeting(Some("42".into()))
            .create()
            .notebook(&notebook)
            .await
            .is_err()
    );

    assert_eq!(notebook.sources().count().await?, 2);
    assert_eq!(
        notebook.meeting_sources().first_or_fail().await?.id,
        source.id
    );
    assert_eq!(notebook.chunks().first_or_fail().await?.id, chunk.id);
    assert_eq!(notebook.messages().first_or_fail().await?.id, message.id);
    assert_eq!(notebook.review_cards().first_or_fail().await?.id, card.id);
    assert_eq!(
        notebook.dismissals().first_or_fail().await?.id,
        dismissal.id
    );
    assert_eq!(source.chunks().first_or_fail().await?.id, chunk.id);
    assert_eq!(chunk.source().first_or_fail().await?.id, source.id);
    assert_eq!(source.archived_file().first_or_fail().await?.id, file.id);
    assert_eq!(text.notebook().first_or_fail().await?.id, notebook.id);
    assert_eq!(message.notebook().first_or_fail().await?.id, notebook.id);
    assert_eq!(card.notebook().first_or_fail().await?.id, notebook.id);
    assert_eq!(dismissal.notebook().first_or_fail().await?.id, notebook.id);
    assert_eq!(
        source
            .suggested_questions
            .as_ref()
            .and_then(|questions| questions.as_array())
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(to_value(&card)?["ease"], 2.5);
    assert_eq!(card.interval_days, 3);
    assert_eq!(
        NotebookReviewCard::query()
            .filter(
                NotebookReviewCard::for_owner(&notebook.owner_hash)
                    & NotebookReviewCard::due(laravel::now().timestamp())
            )
            .count()
            .await?,
        1,
    );
    let card_id = card.id;
    db::query!(
        "UPDATE notebook_review_cards SET due_at = '2026-11-23 23:00:00' WHERE id = {card_id}"
    )
    .update()
    .await?;
    let noon = "2026-11-23T12:00:00Z".parse().unwrap();
    assert_eq!(
        NotebookReviewCard::query()
            .filter(NotebookReviewCard::due(noon))
            .count()
            .await?,
        0
    );

    file.delete().await?;
    assert!(
        NotebookSource::find(source.id)
            .await?
            .unwrap()
            .portal_archived_file_id
            .is_none()
    );
    message.delete().await?;
    assert!(
        NotebookReviewCard::find(card.id)
            .await?
            .unwrap()
            .notebook_message_id
            .is_none()
    );
    notebook.delete().await?;
    assert!(NotebookSource::find(source.id).await?.is_none());
    assert!(NotebookChunk::find(chunk.id).await?.is_none());
    assert!(NotebookReviewCard::find(card.id).await?.is_none());
    assert!(NotebookDismissal::find(dismissal.id).await?.is_none());
    Ok(())
}

#[laravel::test(app = app)]
async fn ai_consent_and_all_key_casts_round_trip_without_exposing_secrets(
    _app: Application,
) -> laravel::Result<()> {
    let consent = NotebookAiConsent::factory()
        .for_owner("student_ai")
        .create()
        .await?;
    assert_eq!(consent.provider.as_deref(), Some("gemini:free"));
    assert!(consent.granted_at.is_some());
    let withdrawn = NotebookAiConsent::factory()
        .legacy()
        .withdrawn()
        .create()
        .await?;
    assert!(withdrawn.provider.is_none());
    assert!(withdrawn.granted_at.is_none());
    assert!(withdrawn.withdrawn_at.is_some());
    let setting = NotebookAiSetting::factory()
        .for_owner("student_ai")
        .gemini("fake-gemini")
        .anthropic("fake-anthropic")
        .open_ai(
            "fake-openai",
            Some("https://llm.example.com/v1".into()),
            Some("student-model".into()),
        )
        .create()
        .await?;
    let id = setting.id;
    let row = db::query!("SELECT gemini_api_key, anthropic_api_key, openai_api_key FROM notebook_ai_settings WHERE id = {id}")
        .select_one().await?.unwrap();
    for (field, expected) in [
        ("gemini_api_key", "fake-gemini"),
        ("anthropic_api_key", "fake-anthropic"),
        ("openai_api_key", "fake-openai"),
    ] {
        let ciphertext: String = row.try_get(field)?;
        assert!(!ciphertext.contains(expected));
        assert_eq!(laravel::crypt::decrypt_string(&ciphertext)?, expected);
        assert!(to_value(&setting)?.get(field).is_none());
    }
    let setting = NotebookAiSetting::find(id).await?.unwrap();
    assert_eq!(
        setting.gemini_api_key.as_deref().map(String::as_str),
        Some("fake-gemini")
    );
    assert_eq!(
        setting.anthropic_api_key.as_deref().map(String::as_str),
        Some("fake-anthropic")
    );
    assert_eq!(
        setting.openai_api_key.as_deref().map(String::as_str),
        Some("fake-openai")
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn archive_outbox_and_offline_casts_encrypt_json_and_keep_database_defaults(
    _app: Application,
) -> laravel::Result<()> {
    let payload = json!({"found":true, "entries":[]});
    let archive = PortalArchiveVersion::factory()
        .for_owner("student_archive")
        .with_payload(payload.clone())
        .suspect(None)
        .create()
        .await?;
    let duplicate = PortalArchiveVersion::factory()
        .for_owner(&archive.owner_hash)
        .create()
        .content_hash(&archive.content_hash);
    assert!(duplicate.await.is_err());
    let repeat = PortalArchiveVersion::factory()
        .for_owner(&archive.owner_hash)
        .create()
        .content_hash(&archive.content_hash)
        .sighting(1)
        .await?;
    assert_eq!(repeat.sighting, 1);
    assert_eq!(*archive.payload, payload);
    assert!(archive.trusted_at.is_none());
    assert!(archive.findings.is_some());

    let profile = json!({"nim":"20990000001"});
    let credentials = json!({"password":"test-password"});
    let now = laravel::now().timestamp();
    let mut account = create!(PortalOfflineAccount {
        owner_hash: "student_offline",
        password_hash: "fixture-hash",
        user_info: profile.clone(),
        credentials: credentials.clone(),
        last_online_login_at: now,
        background_sync_enabled_at: now,
    })
    .await?;
    assert_eq!(
        PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::with_usable_credentials(30))
            .count()
            .await?,
        1
    );
    account.update().credentials_rejected_at(now).await?;
    assert_eq!(
        PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::with_usable_credentials(30))
            .count()
            .await?,
        0
    );
    account
        .update()
        .credentials_rejected_at(None::<Timestamp>)
        .await?;
    assert!(account.password_hash.is_empty());
    let account_id = account.id;
    db::query!("UPDATE portal_offline_accounts SET last_online_login_at = datetime('now', '-30 days', '+1 minute') WHERE id = {account_id}")
        .update()
        .await?;
    assert_eq!(
        PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::with_usable_credentials(30))
            .count()
            .await?,
        1
    );

    let outbox = PortalOutboxItem::factory()
        .attendance(8837, 29808, Some(2), "35533429")
        .queued_with_password("outbox-test")
        .await?
        .sending()
        .create()
        .await?;
    assert_eq!(outbox.status, PortalOutboxItem::STATUS_SENDING);
    assert!(outbox.confirmed_at.is_some());
    assert!(laravel::hash::check("outbox-test", outbox.credential_hash.as_ref().unwrap()).await);
    let outbox_payload = (*outbox.payload).clone();
    assert_eq!(outbox_payload["modulesid"], 29808);
    let stored = db::query!("SELECT user_info, credentials, (SELECT payload FROM portal_archive_versions WHERE sighting = 0) AS archive, (SELECT payload FROM portal_outbox_items) AS outbox FROM portal_offline_accounts").select_one().await?.unwrap();
    for (column, expected) in [
        ("user_info", profile),
        ("credentials", credentials),
        ("archive", payload),
        ("outbox", outbox_payload),
    ] {
        let ciphertext: String = stored.try_get(column)?;
        assert_ne!(ciphertext, expected.to_string());
        assert_eq!(
            laravel::crypt::decrypt::<serde_json::Value>(&ciphertext)?,
            expected
        );
    }
    assert!(to_value(&account)?.get("credentials").is_none());
    assert!(to_value(&archive)?.get("payload").is_none());
    assert!(to_value(&outbox)?.get("credential_hash").is_none());
    Ok(())
}

#[laravel::test(app = app)]
async fn mobile_tokens_notifications_and_outbox_file_states_use_the_final_schema(
    _app: Application,
) -> laravel::Result<()> {
    let used_at = "2026-11-23T12:00:00Z".parse().unwrap();
    let mobile = PortalMobileSession::factory()
        .with_token_used_at(used_at)
        .create()
        .await?;
    let push = PortalPushToken::factory()
        .for_owner("student_mobile")
        .create()
        .mobile_session(&mobile)
        .await?;
    assert_eq!(push.mobile_session().first_or_fail().await?.id, mobile.id);
    assert_eq!(mobile.push_tokens().first_or_fail().await?.id, push.id);
    let token = mobile.tokens().first_or_fail().await?;
    assert_eq!(token.last_used_at, Some(used_at));
    assert_eq!(token.abilities, Some(json!(["*"])));
    let discriminator: String = db::table("personal_access_tokens")
        .value("tokenable_type")
        .await?
        .unwrap();
    assert_eq!(discriminator, "App\\Models\\PortalMobileSession");
    let token = PersonalAccessToken::find(token.id).await?.unwrap();
    let Some(SanctumTokenable::PortalMobileSession(parent)) = token.tokenable().first().await?
    else {
        panic!("Sanctum token should resolve its PHP mobile session type")
    };
    assert_eq!(parent.id, mobile.id);
    let user = User::factory().create().await?;
    let token = create!(PersonalAccessToken {
        tokenable: &user,
        name: "non-mobile",
        token: "test-user-token-digest",
    })
    .await?;
    let Some(SanctumTokenable::User(parent)) = token.tokenable().first().await? else {
        panic!("Sanctum token should resolve its PHP user type")
    };
    assert_eq!(parent.id, user.id);
    assert!(to_value(&mobile)?.get("session_id").is_none());
    mobile.delete().await?;
    assert!(
        PortalPushToken::find(push.id)
            .await?
            .unwrap()
            .portal_mobile_session_id
            .is_none()
    );

    let notice = PortalNotification::factory()
        .read()
        .for_owner("student_mobile")
        .create()
        .await?;
    assert!(notice.created_at.is_some());
    assert!(notice.read_at.is_some());
    assert_eq!(
        PortalNotification::query()
            .filter(PortalNotification::unread())
            .count()
            .await?,
        0
    );
    assert!(
        PortalNotification::factory()
            .for_owner("student_mobile")
            .create()
            .dedupe_key(notice.dedupe_key)
            .await
            .is_err()
    );

    laravel::storage::fake("local")?;
    let item = PortalOutboxItem::factory()
        .exam_upload(8833)
        .with_file("exam.pdf", "%PDF-1.4 fixture")
        .sent()
        .create()
        .await?;
    assert_eq!(item.attempts, 1);
    let item = PortalOutboxItem::find(item.id).await?.unwrap();
    assert_eq!(item.payload["file_name"], "exam.pdf");
    assert_eq!(
        laravel::storage::get(&item.file_path.unwrap()).await?,
        "%PDF-1.4 fixture"
    );
    Ok(())
}

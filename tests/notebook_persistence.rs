#![cfg(feature = "sqlite")]

use app::config::notebook::NotebookConfig;
use app::models::{
    Notebook, NotebookAiConsent, NotebookAiSetting, NotebookMessage, NotebookReviewCard,
    NotebookSource, PortalArchivedFile,
};
use app::notebook::persistence::{ai, artifacts, reviews};
use app::notebook::review::{Grade, ReviewDeck, ReviewTime};
use chrono::TimeDelta;
use laravel::Application;
use laravel::db;
use laravel::model::create;
use laravel::time::Timestamp;
use serde_json::{Value, json};

fn app() -> Application {
    app::testing::configure()
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            (
                "APP_KEY",
                "base64:AQIDBAUGBwgJCgsMDQ4FBgcICQoLDA0ODxAREhMUFRY=",
            ),
            ("APP_CIPHER", "AES-256-CBC"),
        ])
        .refresh_database()
        .create()
}

fn review_now() -> ReviewTime {
    ReviewTime::parse_from_rfc3339("2026-11-24T12:00:00+07:00").unwrap()
}

fn stamp(time: ReviewTime) -> Timestamp {
    Timestamp::from_second(time.timestamp()).unwrap()
}

#[laravel::test(app = app)]
async fn owner_settings_round_trip_encrypted_keys_and_clear(
    _app: Application,
) -> laravel::Result<()> {
    assert!(ai::load_settings("owner").await?.is_none());
    assert!(!ai::clear_settings("owner").await?);

    let setting = ai::save_settings(
        "owner",
        ai::AiSettings {
            provider: Some("openai".into()),
            gemini_api_key: Some("test-gemini-key".into()),
            anthropic_api_key: Some("test-anthropic-key".into()),
            openai_api_key: Some("test-openai-key".into()),
            openai_base_url: Some("https://llm.example.test/v1".into()),
            openai_model: Some("example-model".into()),
        },
    )
    .await?
    .unwrap();
    let loaded = ai::load_settings("owner").await?.unwrap();
    assert_eq!(loaded.id, setting.id);
    assert_eq!(loaded.provider.as_deref(), Some("openai"));
    assert_eq!(
        loaded.openai_base_url.as_deref(),
        Some("https://llm.example.test/v1")
    );
    assert_eq!(loaded.openai_model.as_deref(), Some("example-model"));
    let id = loaded.id;
    let raw = db::query!("SELECT gemini_api_key, anthropic_api_key, openai_api_key FROM notebook_ai_settings WHERE id = {id}")
        .select_one().await?.unwrap();
    let serialized = serde_json::to_value(&loaded)?;
    for (column, value, expected) in [
        (
            "gemini_api_key",
            loaded.gemini_api_key.as_ref(),
            "test-gemini-key",
        ),
        (
            "anthropic_api_key",
            loaded.anthropic_api_key.as_ref(),
            "test-anthropic-key",
        ),
        (
            "openai_api_key",
            loaded.openai_api_key.as_ref(),
            "test-openai-key",
        ),
    ] {
        let ciphertext: String = raw.try_get(column)?;
        assert_ne!(ciphertext, expected);
        assert_eq!(laravel::crypt::decrypt_string(&ciphertext)?, expected);
        assert_eq!(value.map(AsRef::as_ref), Some(expected));
        assert!(serialized.get(column).is_none());
    }
    assert!(ai::load_settings("other").await?.is_none());
    let other = ai::save_settings(
        "other",
        ai::AiSettings {
            provider: Some("anthropic".into()),
            ..Default::default()
        },
    )
    .await?
    .unwrap();
    let updated = ai::save_settings(
        "owner",
        ai::AiSettings {
            provider: Some("gemini".into()),
            gemini_api_key: Some("replacement-key".into()),
            ..Default::default()
        },
    )
    .await?
    .unwrap();
    assert_eq!(updated.id, id);
    assert_eq!(
        updated.gemini_api_key.as_ref().map(AsRef::as_ref),
        Some("replacement-key")
    );
    assert!(updated.openai_api_key.is_none());
    assert!(updated.openai_base_url.is_none());
    assert!(updated.anthropic_api_key.is_none());
    assert!(
        ai::save_settings("owner", ai::AiSettings::default())
            .await?
            .is_none()
    );
    assert!(ai::load_settings("owner").await?.is_none());
    assert_eq!(ai::load_settings("other").await?.unwrap().id, other.id);
    assert!(ai::clear_settings("other").await?);
    Ok(())
}

#[laravel::test(app = app)]
async fn settings_propagate_write_errors_without_creating_a_row(
    _app: Application,
) -> laravel::Result<()> {
    db::query!("CREATE TRIGGER reject_settings BEFORE INSERT ON notebook_ai_settings BEGIN SELECT RAISE(ABORT, 'settings write rejected'); END").statement().await?;
    assert!(
        ai::save_settings(
            "owner",
            ai::AiSettings {
                provider: Some("gemini".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(NotebookAiSetting::query().count().await?, 0);
    Ok(())
}

#[laravel::test(app = app)]
async fn consent_tracks_provider_and_withdrawal_per_owner(
    _app: Application,
) -> laravel::Result<()> {
    let now = stamp(review_now());
    let later = stamp(review_now() + TimeDelta::minutes(30));
    assert!(!ai::consent_granted("owner", "gemini").await?);
    assert!(!ai::withdraw_consent("owner", now).await?);
    assert!(ai::load_consent("owner").await?.is_none());

    let first = ai::grant_consent("owner", "gemini:free+anthropic", now).await?;
    assert_eq!(first.granted_at, Some(now));
    assert!(ai::consent_granted("owner", "gemini+anthropic").await?);
    assert!(!ai::consent_granted("owner", "gemini+anthropic:free").await?);
    assert!(!ai::consent_granted("owner", "gemini").await?);
    assert!(!ai::consent_granted("other", "gemini:free+anthropic").await?);
    let repeated = ai::grant_consent("owner", "gemini+anthropic", later).await?;
    assert_eq!(repeated.granted_at, Some(now));

    let changed = ai::grant_consent("owner", "openai@llm.example.test", later).await?;
    assert_eq!(changed.id, first.id);
    assert_eq!(changed.granted_at, Some(later));
    assert!(!ai::consent_granted("owner", "gemini:free+anthropic").await?);
    assert!(ai::consent_granted("owner", "openai@llm.example.test").await?);
    assert!(!ai::consent_granted("owner", "openai@another.example.test").await?);

    assert!(ai::withdraw_consent("owner", later).await?);
    assert!(!ai::withdraw_consent("owner", now).await?);
    let withdrawn = ai::load_consent("owner").await?.unwrap();
    assert_eq!(withdrawn.withdrawn_at, Some(later));
    assert!(withdrawn.granted_at.is_none());
    assert!(!ai::consent_granted("owner", "openai@llm.example.test").await?);
    let regranted = ai::grant_consent("owner", "openai@llm.example.test", later).await?;
    assert!(regranted.withdrawn_at.is_none());

    create!(NotebookAiConsent {
        owner_hash: "legacy",
        granted_at: now
    })
    .await?;
    assert!(ai::consent_granted("legacy", "gemini:free").await?);
    assert!(ai::consent_granted("legacy", "gemini").await?);
    assert!(!ai::consent_granted("legacy", "anthropic").await?);
    Ok(())
}

fn source(title: &str, chunks: &[&str]) -> artifacts::SourceWrite {
    artifacts::SourceWrite {
        id: None,
        kind: NotebookSource::KIND_TEXT.into(),
        archived_file_id: None,
        archived_source_url: None,
        meeting_id: Some("meeting-2".into()),
        meeting_number: Some(2),
        title: title.into(),
        mime: Some("text/plain".into()),
        disk_path: None,
        status: NotebookSource::STATUS_READY.into(),
        error: None,
        summary: Some("A study source".into()),
        topics: Some(json!(["Databases"])),
        suggested_questions: Some(json!(["What is 3NF?"])),
        char_count: chunks.iter().map(|chunk| chunk.len() as i64).sum(),
        page_count: Some(1),
        truncated: false,
        queued_at: None,
        requested_at: None,
        chunks: chunks
            .iter()
            .map(|content| artifacts::ChunkWrite {
                content: (*content).into(),
                page: Some(1),
            })
            .collect(),
    }
}

fn message(kind: &str, content: &str) -> artifacts::MessageWrite {
    artifacts::MessageWrite {
        role: NotebookMessage::ROLE_ASSISTANT.into(),
        kind: kind.into(),
        content: content.into(),
        citations: Some(json!([{ "n": 1, "source_id": 42 }])),
        context: Some(
            json!({ "sources": [{ "id": 42, "meeting_number": 2 }], "practice": { "missed": [1] } }),
        ),
        pinned: kind == NotebookMessage::KIND_NOTE,
    }
}

#[laravel::test(app = app)]
async fn notebook_artifacts_store_and_replace_owned_records(
    _app: Application,
) -> laravel::Result<()> {
    assert!(artifacts::find_notebook("owner", 1).await?.is_none());
    assert!(
        artifacts::find_course_notebook("owner", "course-1")
            .await?
            .is_none()
    );
    let custom = artifacts::create_notebook("owner", "Custom", None).await?;
    assert_eq!(custom.kind, Notebook::KIND_CUSTOM);
    let notebook = artifacts::create_notebook(
        "owner",
        "Course",
        Some(artifacts::CourseNotebook {
            key: "course-1".into(),
            name: Some("Databases".into()),
            code: Some("DB".into()),
            lecturer_name: None,
            class_params: Some(json!({"course_id": "42"})),
        }),
    )
    .await?;
    assert_eq!(notebook.kind, Notebook::KIND_COURSE);
    let course = artifacts::find_course_notebook("owner", "course-1")
        .await?
        .unwrap();
    assert_eq!(course.id, notebook.id);
    assert_eq!(course.class_params, Some(json!({"course_id": "42"})));
    assert_eq!(
        artifacts::find_notebook("owner", notebook.id)
            .await?
            .unwrap()
            .id,
        notebook.id
    );
    assert!(
        artifacts::find_notebook("other", notebook.id)
            .await?
            .is_none()
    );
    assert!(
        artifacts::find_course_notebook("other", "course-1")
            .await?
            .is_none()
    );

    let archived = PortalArchivedFile::factory()
        .for_owner("owner")
        .create()
        .await?;
    let mut draft = source("Archived", &["one", "two"]);
    draft.kind = NotebookSource::KIND_ARCHIVED_FILE.into();
    draft.archived_file_id = Some(archived.id);
    let dismissal = || artifacts::DismissalWrite {
        kind: "meeting".into(),
        reference: "meeting-2".into(),
    };
    let saved = artifacts::save_artifacts(
        "owner",
        notebook.id,
        artifacts::ArtifactBatch {
            sources: vec![draft],
            messages: vec![
                message(NotebookMessage::KIND_CHAT, "A reply"),
                message(NotebookMessage::KIND_NOTE, "A note"),
            ],
            dismissals: vec![dismissal(), dismissal()],
        },
    )
    .await?;
    let stored = &saved.sources[0];
    assert_eq!(
        stored.archived_file().first().await?.unwrap().id,
        archived.id
    );
    assert_eq!(
        stored.archived_source_url.as_deref(),
        Some(archived.source_url.as_str())
    );
    let chunks = stored
        .chunks()
        .order_by(app::models::NotebookChunk::position.asc())
        .get()
        .await?;
    assert_eq!(
        chunks
            .iter()
            .map(|chunk| (
                chunk.notebook_id,
                chunk.position,
                chunk.page,
                chunk.content.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            (notebook.id, 0, Some(1), "one"),
            (notebook.id, 1, Some(1), "two")
        ]
    );
    let stored_messages = notebook
        .messages()
        .order_by(NotebookMessage::id.asc())
        .get()
        .await?;
    assert_eq!(saved.messages.len(), 2);
    assert_eq!(stored_messages[0].content, "A reply");
    assert_eq!(
        stored_messages[0].citations,
        message(NotebookMessage::KIND_CHAT, "").citations
    );
    assert!(!stored_messages[0].pinned);
    assert_eq!(stored_messages[1].kind, NotebookMessage::KIND_NOTE);
    assert_eq!(
        stored_messages[1].context,
        message(NotebookMessage::KIND_NOTE, "").context
    );
    assert!(stored_messages[1].pinned);
    assert_eq!(saved.dismissals[0].id, saved.dismissals[1].id);
    assert_eq!(notebook.dismissals().count().await?, 1);

    let mut replacement = source("Replaced", &[]);
    replacement.id = Some(stored.id);
    let updated = artifacts::save_artifacts(
        "owner",
        notebook.id,
        artifacts::ArtifactBatch {
            sources: vec![replacement],
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(updated.sources[0].id, stored.id);
    let refreshed = NotebookSource::find(stored.id).await?.unwrap();
    assert_eq!(refreshed.title, "Replaced");
    assert!(refreshed.portal_archived_file_id.is_none());
    assert_eq!(refreshed.chunks().count().await?, 0);
    let empty =
        artifacts::save_artifacts("owner", notebook.id, artifacts::ArtifactBatch::default())
            .await?;
    assert!(empty.sources.is_empty() && empty.messages.is_empty() && empty.dismissals.is_empty());
    assert!(
        artifacts::save_artifacts("other", notebook.id, artifacts::ArtifactBatch::default())
            .await
            .is_err()
    );
    let mut mismatched = source("Wrong notebook", &[]);
    mismatched.id = Some(stored.id);
    assert!(
        artifacts::save_artifacts(
            "owner",
            custom.id,
            artifacts::ArtifactBatch {
                sources: vec![mismatched],
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    let foreign_file = PortalArchivedFile::factory()
        .for_owner("other")
        .create()
        .await?;
    let mut mismatched = source("Wrong archived file", &[]);
    mismatched.archived_file_id = Some(foreign_file.id);
    assert!(
        artifacts::save_artifacts(
            "owner",
            notebook.id,
            artifacts::ArtifactBatch {
                sources: vec![mismatched],
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn later_artifact_failure_rolls_back_source_metadata_chunks_and_messages(
    _app: Application,
) -> laravel::Result<()> {
    let notebook = artifacts::create_notebook("owner", "Test", None).await?;
    let initial = artifacts::save_artifacts(
        "owner",
        notebook.id,
        artifacts::ArtifactBatch {
            sources: vec![source("Original", &["original chunk"])],
            ..Default::default()
        },
    )
    .await?;
    let id = initial.sources[0].id;
    db::query!("CREATE TRIGGER reject_message BEFORE INSERT ON notebook_messages WHEN NEW.content = 'rejected' BEGIN SELECT RAISE(ABORT, 'message write rejected'); END").statement().await?;
    let mut replacement = source("New title", &["new chunk"]);
    replacement.id = Some(id);
    let error = artifacts::save_artifacts(
        "owner",
        notebook.id,
        artifacts::ArtifactBatch {
            sources: vec![replacement, source("New source", &["another chunk"])],
            messages: vec![
                message(NotebookMessage::KIND_CHAT, "accepted"),
                message(NotebookMessage::KIND_CHAT, "rejected"),
            ],
            ..Default::default()
        },
    )
    .await
    .err()
    .unwrap();
    assert!(format!("{error:#}").contains("message write rejected"));
    let original = NotebookSource::find(id).await?.unwrap();
    assert_eq!(original.title, "Original");
    assert_eq!(
        original.chunks().first_or_fail().await?.content,
        "original chunk"
    );
    assert_eq!(notebook.sources().count().await?, 1);
    assert_eq!(notebook.messages().count().await?, 0);
    Ok(())
}

#[laravel::test(app = app)]
async fn review_session_uses_owned_cards_daily_limit_and_persisted_grades(
    app: Application,
) -> laravel::Result<()> {
    let a = artifacts::create_notebook("owner", "A", None).await?;
    let b = artifacts::create_notebook("owner", "B", None).await?;
    let other = artifacts::create_notebook("other", "Other", None).await?;
    let now = review_now();
    let yesterday = now - TimeDelta::days(1);
    let tomorrow = now + TimeDelta::days(1);
    let mut config = app.config().section::<NotebookConfig>().clone();
    config.limits.review_new_per_day = 1;
    let deck = ReviewDeck::new(&config);
    let fresh_a = create!(NotebookReviewCard {
        notebook_id: a.id,
        front: "A",
        back: "a",
        due_at: stamp(yesterday)
    })
    .await?;
    let fresh_b = create!(NotebookReviewCard {
        notebook_id: b.id,
        front: "B",
        back: "b",
        due_at: stamp(now)
    })
    .await?;
    let learned = create!(NotebookReviewCard {
        notebook_id: b.id,
        front: "C",
        back: "c",
        due_at: stamp(now),
        first_reviewed_at: stamp(yesterday),
        reps: 1,
        interval_days: 1
    })
    .await?;
    create!(NotebookReviewCard {
        notebook_id: a.id,
        front: "D",
        back: "d",
        due_at: stamp(tomorrow)
    })
    .await?;
    create!(NotebookReviewCard {
        notebook_id: other.id,
        front: "E",
        back: "e",
        due_at: stamp(now)
    })
    .await?;
    let empty = reviews::review_session("unknown", &deck, 10, now).await?;
    assert!(empty.cards.is_empty());
    assert!(empty.next_due_at.is_none());
    assert_eq!(
        reviews::due_cards("owner", stamp(now))
            .await?
            .iter()
            .map(|card| card.id)
            .collect::<Vec<_>>(),
        [fresh_a.id, fresh_b.id, learned.id]
    );
    let session = reviews::review_session("owner", &deck, 10, now).await?;
    assert_eq!(
        session.cards.iter().map(|card| card.id).collect::<Vec<_>>(),
        [learned.id, fresh_a.id]
    );
    assert_eq!(session.counts.total, 4);
    assert_eq!(session.counts.due, 2);
    assert_eq!(session.next_due_at, Some(tomorrow));

    assert!(
        reviews::grade_card("other", fresh_a.id, Grade::Mudah, now)
            .await
            .is_err()
    );
    let graded = reviews::grade_card("owner", fresh_a.id, Grade::Mudah, now).await?;
    assert_eq!(graded.due_at, stamp(now + TimeDelta::days(3)));
    assert_eq!(
        (graded.interval_days, graded.reps, graded.lapses),
        (3, 1, 0)
    );
    assert_eq!(graded.ease, "2.65".parse()?);
    assert_eq!(graded.first_reviewed_at, Some(stamp(now)));
    assert_eq!(graded.last_reviewed_at, Some(stamp(now)));
    let session = reviews::review_session("owner", &deck, 10, now).await?;
    assert_eq!(session.counts.new_today, 1);
    assert_eq!(
        session.cards.iter().map(|card| card.id).collect::<Vec<_>>(),
        [learned.id]
    );

    let suspended = reviews::edit_card(
        "owner",
        learned.id,
        reviews::ReviewCardChanges {
            front: Some(" Updated "),
            suspended: Some(true),
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(suspended.front, "Updated");
    assert_eq!(suspended.due_at, learned.due_at);
    assert!(
        reviews::grade_card("owner", learned.id, Grade::Lagi, now)
            .await
            .is_err()
    );
    assert!(
        reviews::edit_card(
            "owner",
            learned.id,
            reviews::ReviewCardChanges {
                back: Some(" "),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    let session = reviews::review_session("owner", &deck, 10, now).await?;
    assert!(session.cards.is_empty());
    assert_eq!(session.counts.suspended, 1);
    reviews::edit_card(
        "owner",
        learned.id,
        reviews::ReviewCardChanges {
            suspended: Some(false),
            ..Default::default()
        },
    )
    .await?;
    reviews::grade_card("owner", learned.id, Grade::Lagi, now).await?;
    let failed = NotebookReviewCard::find(learned.id).await?.unwrap();
    assert_eq!(failed.first_reviewed_at, Some(stamp(yesterday)));
    assert_eq!(failed.last_reviewed_at, Some(stamp(now)));
    assert_eq!(
        (failed.interval_days, failed.reps, failed.lapses),
        (0, 0, 1)
    );
    assert_eq!(failed.ease, "2.3".parse()?);
    assert_eq!(failed.due_at, stamp(now + TimeDelta::minutes(10)));
    assert!(!reviews::delete_card("other", learned.id).await?);
    assert!(reviews::delete_card("owner", learned.id).await?);
    assert!(!reviews::delete_card("owner", learned.id).await?);
    Ok(())
}

#[laravel::test(app = app)]
async fn review_import_skips_duplicates_and_invalid_cards_respects_capacity_and_rolls_back(
    app: Application,
) -> laravel::Result<()> {
    let notebook = artifacts::create_notebook("owner", "Test", None).await?;
    let other_notebook = artifacts::create_notebook("owner", "Other", None).await?;
    let saved = artifacts::save_artifacts("owner", notebook.id, artifacts::ArtifactBatch {
        messages: vec![
            message("flashcards", r#"[{"front":"A","back":"a","topic":"SQL","citations":[1]},{"front":"B","back":"b"},{"front":"","back":"invalid"},{"front":"C","back":"c"}]"#),
            message("quiz", r#"[{"question":"Skip","options":["One"],"answer_index":0},{"question":"Keep","options":["Two"],"answer_index":0}]"#),
            message("flashcards", "[]"),
            message(NotebookMessage::KIND_CHAT, "Not cards"),
        ],
        ..Default::default()
    }).await?;
    let [flashcards, quiz, empty, non_review] = saved.messages.as_slice() else {
        panic!("expected four messages")
    };
    let mut config = app.config().section::<NotebookConfig>().clone();
    config.limits.max_review_cards = 2;
    let deck = ReviewDeck::new(&config);
    let now = review_now();
    db::query!("CREATE TRIGGER reject_review BEFORE INSERT ON notebook_review_cards WHEN NEW.front = 'B' BEGIN SELECT RAISE(ABORT, 'review write rejected'); END").statement().await?;
    let error = reviews::import_cards("owner", notebook.id, flashcards.id, &deck, false, now)
        .await
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("review write rejected"));
    assert_eq!(notebook.review_cards().count().await?, 0);
    db::query!("DROP TRIGGER reject_review").statement().await?;

    assert!(
        reviews::import_cards("other", notebook.id, flashcards.id, &deck, false, now)
            .await
            .is_err()
    );
    assert!(
        reviews::import_cards("owner", other_notebook.id, flashcards.id, &deck, false, now)
            .await
            .is_err()
    );
    assert!(
        reviews::import_cards("owner", notebook.id, non_review.id, &deck, false, now)
            .await
            .is_err()
    );
    assert_eq!(
        reviews::import_cards("owner", notebook.id, empty.id, &deck, false, now).await?,
        reviews::ImportSummary::default()
    );
    let imported =
        reviews::import_cards("owner", notebook.id, flashcards.id, &deck, false, now).await?;
    assert_eq!(
        imported,
        reviews::ImportSummary {
            imported: 2,
            skipped: 1,
            full: true
        }
    );
    let repeated =
        reviews::import_cards("owner", notebook.id, flashcards.id, &deck, false, now).await?;
    assert_eq!(
        repeated,
        reviews::ImportSummary {
            imported: 0,
            skipped: 3,
            full: true
        }
    );
    let first = notebook
        .review_cards()
        .filter(NotebookReviewCard::item_index.eq(0))
        .first_or_fail()
        .await?;
    assert_eq!(first.notebook_message_id, Some(flashcards.id));
    assert_eq!(first.front, "A");
    assert_eq!(first.back, "a");
    assert_eq!(first.topic.as_deref(), Some("SQL"));
    assert_eq!(first.meeting_number, Some(2));
    assert_eq!(first.citations, Some(json!([{ "n": 1, "source_id": 42 }])));
    assert_eq!(first.due_at, stamp(now));
    assert_eq!(first.ease, "2.5".parse()?);
    reviews::delete_card("owner", first.id).await?;
    let quiz_summary =
        reviews::import_cards("owner", notebook.id, quiz.id, &deck, false, now).await?;
    assert_eq!(quiz_summary.imported, 1);
    let quiz_card = notebook
        .review_cards()
        .filter(NotebookReviewCard::notebook_message_id.eq(quiz.id))
        .first_or_fail()
        .await?;
    assert_eq!(quiz_card.item_index, Some(1));
    assert_eq!(quiz_card.front, "Keep");
    assert_eq!(quiz_card.back, "Jawaban: Two");
    assert_eq!(quiz_card.citations, Some(Value::Array(Vec::new())));
    Ok(())
}

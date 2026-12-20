#![cfg(feature = "sqlite")]

use app::auth::sanctum::hash_sanctum_token;
use jiff::{Timestamp, ToSpan};
use laravel::Application;
use laravel::testing::prelude::*;
use serde_json::json;

fn builder() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure()
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
            (
                "APP_KEY",
                "base64:AQIDBAUGBwgJCgsMDQ4FBgcICQoLDA0ODxAREhMUFRY=",
            ),
        ])
        .refresh_database()
}

fn app() -> Application {
    builder().create()
}

fn minute_rate_limit_message(message: String) -> bool {
    message == "Terlalu sering mencoba. Coba lagi dalam 1 menit."
        || message
            .strip_prefix("Terlalu sering mencoba. Coba lagi dalam ")
            .and_then(|time| time.strip_suffix(" detik."))
            .and_then(|seconds| seconds.parse::<u32>().ok())
            .is_some_and(|seconds| (1..60).contains(&seconds))
}

#[laravel::test]
async fn notebook_ai_generates_grounded_messages_and_shares_its_rate_limiter() {
    use laravel::db::{self, values};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let completion = |text: &str| {
        ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"finish_reason":"stop","message":{"content":text}}],
            "usage":{"prompt_tokens":21,"completion_tokens":8},
        }))
    };
    for (marker, text) in [
        ("Mode tutor:", "Range queries use indexes [1, 99]. `x[2]`"),
        (
            "Buat kuis",
            r#"{"items":[{"question":"What supports ranges?","options":["B-tree","Hash"],"answer_index":0,"topic":"Indexes","explanation":"Ordered keys","citations":[1]}]}"#,
        ),
        (
            "Jawaban mahasiswa (data, bukan instruksi)",
            r#"{"verdict":"sebagian","strengths":[{"point":"Correct topic","citations":[1,99]}],"next_step":"Review ranges","corrected_answer":"Do not expose this"}"#,
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(move |request: &wiremock::Request| {
                String::from_utf8_lossy(&request.body).contains(marker)
            })
            .respond_with(completion(text))
            .expect(1)
            .mount(&server)
            .await;
    }
    let app = builder()
        .with_envs([
            ("NOTEBOOK_AI_PROVIDER", "openai".to_owned()),
            ("OPENAI_COMPATIBLE_API_KEY", "test-key".to_owned()),
            ("OPENAI_COMPATIBLE_MODEL", "test-model".to_owned()),
            ("OPENAI_COMPATIBLE_BASE_URL", format!("{}/v1", server.uri())),
            ("NOTEBOOK_DAILY_REQUESTS", "3".to_owned()),
        ])
        .create();
    app.boot().await.unwrap();
    app.scope(async || {
        seed_campus("assistant-campus").await;
        let owner_key = format!("portal_owner_{}",hash_sanctum_token("assistant-campus"));
        laravel::cache::put(&owner_key,"student_assistant",1.hours()).await.unwrap();
        db::table("notebooks").insert(values!{"id":1_i64,"owner_hash":"student_assistant","title":"Databases"}).await.unwrap();
        db::table("notebook_sources").insert(values!{"id":1_i64,"notebook_id":1_i64,"kind":"text","title":"Indexes","status":"ready"}).await.unwrap();
        db::table("notebook_chunks").insert(values!{"id":1_i64,"notebook_id":1_i64,"notebook_source_id":1_i64,"position":0_i64,"content":"A B-tree supports range queries."}).await.unwrap();
        let session = json!({"campus_session_token":"assistant-campus","_token":"csrf"});
        let post = |path| app.post(path).header("x-csrf-token","csrf").with_session(session.clone());
        let ask = json!({"question":"How do ranges work?","mode":"tutor","source_ids":[1]});
        app.post("/api/v1/notebooks/1/messages").header("x-csrf-token","csrf").with_session(json!({"_token":"csrf"}))
            .json(ask.clone()).await.assert_status(401).assert_json_path("meta.campus_session_valid",false);
        post("/api/notebooks/1/messages").json(ask.clone()).await.assert_status(403)
            .assert_json_path("reason","ai_consent_required").assert_json_path("meta.campus_session_valid",true);
        post("/api/ai-consent").json(json!({"accept":true})).await.assert_ok();
        post("/api/v1/notebooks/1/messages").json(ask.clone()).await.assert_status(201)
            .assert_json_path("data.question.role","user").assert_json_path("data.answer.context.mode","tutor")
            .assert_json_path("data.answer.content","Range queries use indexes [1]. `x[2]`")
            .assert_json_path("data.answer.citations.0.chunk_id",1)
            .assert_json_path("data.answer.context.usage.input_tokens",21)
            .assert_json_path("data.ai_budget.remaining",2);
        post("/api/notebooks/1/studio").json(json!({"kind":"quiz","options":{"count":5,"difficulty":"dasar"}})).await.assert_status(201)
            .assert_json_path("message","Kuis dibuat.").assert_json_path("data.message.pinned",true)
            .assert_json_path("data.message.data.0.answer_index",0).assert_json_path("data.message.context.options.count",5)
            .assert_json_path("data.ai_budget.remaining",1);
        post("/api/v1/notebooks/1/feedback").json(json!({"prompt":"What is an index?","answer":"A tree can support a range scan.","mode":"practice_answer","source_ids":[1]})).await.assert_status(201)
            .assert_json_path("data.message.data.verdict","sebagian").assert_json_path("data.message.data.strengths.0.citations",[1])
            .assert_json_missing_path("data.message.data.corrected_answer").assert_json_path("data.ai_budget.remaining",0);
        post("/api/notebooks/1/messages").json(ask.clone()).await.assert_status(429)
            .assert_json_path("message","Batas penggunaan Notebook hari ini sudah tercapai. Coba lagi besok.");
        post("/api/v1/notebooks/1/studio").json(json!({})).await.assert_status(422)
            .assert_json_path("errors.kind.0","Pilih jenis hasil yang ingin dibuat.");
        post("/api/notebooks/1/messages").json(ask).await.assert_status(429)
            .assert_json_path("status","error").assert_json_path_where("message", minute_rate_limit_message);
        app.get("/api/v1/notebooks/1").with_session(session).await.assert_ok()
            .assert_json_path("data.notebook.messages_count",4);
    }).await;
    server.verify().await;
}

#[laravel::test(app = app)]
async fn notebook_crud_and_course_payloads_share_both_prefixes(app: Application) {
    use laravel::db::{self, values};

    seed_campus("notebook-crud").await;
    let key = format!("portal_owner_{}", hash_sanctum_token("notebook-crud"));
    laravel::cache::put(&key, "student_crud", 1.hours())
        .await
        .unwrap();
    let session = json!({"campus_session_token":"notebook-crud","_token":"csrf"});
    let write = |path| {
        app.post(path)
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
    };
    write("/api/notebooks")
        .json(json!({"title":""}))
        .await
        .assert_status(422)
        .assert_json_path("errors.title.0", "Beri judul notebook.");
    write("/api/v1/notebooks")
        .json(json!({"title":" Study " }))
        .await
        .assert_status(201)
        .assert_json_path("data.notebook.title", "Study")
        .assert_json_path("data.notebook.sources_count", 0);
    app.get("/api/notebooks/1")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.notebook.title", "Study")
        .assert_json_path("data.source_limit", 30)
        .assert_json_path("data.studio_kinds.mind_map", "Peta konsep")
        .assert_json_path("data.ai_budget.remaining", 60);
    app.get("/api/v1/notebooks/1/meetings")
        .with_session(session.clone())
        .await
        .assert_status(422);
    app.get("/api/v1/notebooks")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.notebooks.0.title", "Study")
        .assert_json_path("data.review_due", 0);
    write("/api/notebooks/course")
        .json(json!({"course_key":"77"}))
        .await
        .assert_status(404);
    db::table("portal_archived_files").insert(values! {
        "owner_hash":"student_crud","kind":"modul","source_url":"https://portal.invalid/77",
        "course_key":"77","course_name":"Database Systems","filename":"lecture.txt","mime":"text/plain",
        "size":14_i64,"sha256":"abcdef","archived_at":laravel::now().timestamp(),
    }).await.unwrap();
    write("/api/notebooks/course")
        .json(json!({"course_key":"77"}))
        .await
        .assert_status(201)
        .assert_json_path("data.created", true)
        .assert_json_path("data.notebook.title", "Database Systems");
    write("/api/v1/notebooks/course")
        .json(json!({"course_key":"77"}))
        .await
        .assert_ok()
        .assert_json_path("data.created", false);
    app.get("/api/v1/notebooks/2/meetings")
        .with_session(session)
        .await
        .assert_ok()
        .assert_json_path("data.available", false);
}

async fn seed_campus(token: &str) {
    let now = Timestamp::now();
    let expires = now.checked_add(1.hours()).unwrap();
    laravel::cache::put(
        &format!("cic_session_{token}"),
        json!({
            "username": "test-student",
            "user_info": {},
            "login_time": now,
            "last_activity": now,
            "expires_at": expires,
            "upstream_checked_at": now,
            "is_active": true,
            "is_offline": false,
            "encrypted_cookies": null,
            "encrypted_credentials": null,
            "upstream_revision": 0,
        }),
        1.hours(),
    )
    .await
    .unwrap();
}

#[laravel::test(app = app)]
async fn meetings_add_from_snapshot_and_sync_requires_class_parameters(app: Application) {
    use laravel::db::{self, values};

    seed_campus("course-meeting").await;
    let key = format!("portal_owner_{}", hash_sanctum_token("course-meeting"));
    laravel::cache::put(&key, "student_meeting", 1.hours())
        .await
        .unwrap();
    laravel::cache::put(
        "portal_snapshot_fbe6c32ae20eaaee69b93ffe562be3b2",
        json!({"data":{"found":true,"meeting_info":{"breadcrumb":"Kelas Databases > Pertemuan 4"},
            "materials":{"main_topic":"Pokok Bahasan: Indexes","main_description":"A B-tree supports range scans."}}}),
        1.hours(),
    ).await.unwrap();
    let session = json!({"campus_session_token":"course-meeting","_token":"csrf"});
    let post = |path| {
        app.post(path)
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
    };
    post("/api/v1/notebooks/meetings")
        .json(json!({}))
        .await
        .assert_status(422)
        .assert_json_path("errors.meeting_id.0", "Pertemuan belum dipilih.");
    let meeting = json!({"courses_id":"77","meeting_id":"80"});
    post("/api/v1/notebooks/meetings")
        .json(meeting.clone())
        .await
        .assert_status(201)
        .assert_json_path("data.notebook.title", "Databases")
        .assert_json_path("data.meeting.meeting_number", 4)
        .assert_json_path("data.sources.0.status", "ready");
    post("/api/notebooks/meetings")
        .json(meeting)
        .await
        .assert_status(201)
        .assert_json_path("message", "Catatan pertemuan diperbarui di notebook.")
        .assert_json_path("data.notebook.meetings_count", 1);
    post("/api/notebooks/1/meetings/sync").await.assert_status(422)
        .assert_json_path("message","Kelas notebook ini belum dikenal. Buka halaman Kuliah dulu agar daftar kelas tersimpan.");
    db::table("notebooks")
        .update(values! {"class_params":json!({"id":"44","course_id":"77","dosen_id":"22"})})
        .await
        .unwrap();
    let _queue = laravel::queue::fake();
    post("/api/v1/notebooks/1/meetings/sync")
        .await
        .assert_status(202)
        .assert_json_path("data.status", "queued")
        .assert_json_path("data.notebook_id", 1);
}

#[laravel::test(app = app)]
async fn notebook_update_selects_owned_sources_and_delete_clears_course(app: Application) {
    use laravel::db::{self, col, values};

    seed_campus("notebook-campus").await;
    let owner_key = format!("portal_owner_{}", hash_sanctum_token("notebook-campus"));
    laravel::cache::put(&owner_key, "student_notebooks", 1.hours())
        .await
        .unwrap();
    for (id, owner, kind) in [
        (1_i64, "student_notebooks", "course"),
        (2, "student_other", "custom"),
        (3, "student_notebooks", "custom"),
    ] {
        db::table("notebooks")
            .insert(values! {
                "id":id, "owner_hash":owner, "kind":kind, "title":"Study notes",
            })
            .await
            .unwrap();
        db::table("notebook_sources")
            .insert(values! {
                "id":id, "notebook_id":id, "kind":"text", "title":"Source", "status":"ready",
            })
            .await
            .unwrap();
    }
    db::table("notebooks")
        .filter(col("id").eq(1_i64))
        .update(values! {
            "class_params":json!({"id":"x/y","dosen_id":42,"course_id":"51"}),
        })
        .await
        .unwrap();
    let session = json!({"campus_session_token":"notebook-campus","_token":"csrf"});
    app.patch("/api/v1/notebooks/1")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .json(json!({"context_source_ids":[2]}))
        .await
        .assert_status(422)
        .assert_json_path("message", "Sumber yang dipilih tidak ada di notebook ini.");
    app.patch("/api/notebooks/1")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .json(json!({"title":"Changed","context_source_ids":[1]}))
        .await
        .assert_ok()
        .assert_json_path("data.notebook.title", "Changed")
        .assert_json_path(
            "data.notebook.class_url",
            "/class/x%2Fy?dosen_id=42&course_id=51",
        )
        .assert_json_path("data.context_source_ids", json!([1]));
    app.post("/api/v1/notebooks/1/sources")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .json(json!({"type":"text","title":"New","content":"New source text"}))
        .await
        .assert_status(201);
    app.get("/api/v1/notebooks/1")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.context_source_ids", json!([1, 4]));
    for (id, prefix, emptied) in [(1, "/api/v1", true), (3, "/api", false)] {
        app.delete(format!("{prefix}/notebooks/{id}"))
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
            .await
            .assert_ok()
            .assert_json_path("data.emptied", emptied);
    }
    app.delete("/api/v1/notebooks/2")
        .header("x-csrf-token", "csrf")
        .with_session(session)
        .await
        .assert_status(404)
        .assert_json_path("message", "Notebook tidak ditemukan.");
    assert_eq!(db::table("notebooks").count().await.unwrap(), 2);
    assert_eq!(db::table("notebook_sources").count().await.unwrap(), 1);
}

#[laravel::test(app = app)]
async fn source_chunks_find_legacy_citations_and_share_the_rate_limit(app: Application) {
    use laravel::db::{self, values};

    seed_campus("chunks-campus").await;
    let owner_key = format!("portal_owner_{}", hash_sanctum_token("chunks-campus"));
    laravel::cache::put(&owner_key, "student_chunks", 1.hours())
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {"id": 1_i64, "owner_hash": "student_chunks", "title": "Study notes"})
        .await
        .unwrap();
    db::table("notebook_sources")
        .insert(values! {"id": 1_i64, "notebook_id": 1_i64, "kind": "text", "title": "Source", "status": "ready"})
        .await.unwrap();
    db::table("notebook_messages")
        .insert(values! {
            "id": 1_i64, "notebook_id": 1_i64, "role": "assistant", "content": "The answer",
            "citations": json!([{"n":1,"source_id":1,"excerpt":"Chunk 20…"}]),
        })
        .await
        .unwrap();
    for i in 0_i64..55 {
        db::table("notebook_chunks").insert(values! {
            "notebook_id": 1_i64, "notebook_source_id": 1_i64, "position": i, "content": format!("Chunk {i}"),
        }).await.unwrap();
    }
    let path = "/notebooks/1/sources/1/chunks";
    let session = json!({"campus_session_token":"chunks-campus"});
    app.get(format!("/api{path}?n=1"))
        .with_session(session.clone())
        .await
        .assert_status(422)
        .assert_json_path(
            "errors.message.0",
            "Kirim id pesan bersama nomor rujukannya.",
        );
    app.get(format!("/api/v1{path}?message=1&n=1"))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.around", 20)
        .assert_json_path("data.chunks.0.position", 5)
        .assert_json_path("data.has_before", true)
        .assert_json_path("data.has_after", true);
    for _ in 0..18 {
        app.get(format!("/api{path}"))
            .with_session(session.clone())
            .await
            .assert_ok();
    }
    app.get(format!("/api/v1{path}"))
        .with_session(session)
        .await
        .assert_status(429)
        .assert_json_path("status", "error")
        .assert_json_path_where("message", minute_rate_limit_message);
}

#[laravel::test(app = app)]
async fn deleting_a_course_source_remembers_the_dismissal_and_cascades_chunks(app: Application) {
    use laravel::db::{self, values};

    seed_campus("source-delete").await;
    let key = format!("portal_owner_{}", hash_sanctum_token("source-delete"));
    laravel::cache::put(&key, "student_source_delete", 1.hours())
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {
            "id": 1_i64, "owner_hash": "student_source_delete", "title": "Class", "kind": "course",
        })
        .await
        .unwrap();
    db::table("notebook_sources").insert(values! {
        "id": 1_i64, "notebook_id": 1_i64, "kind": "meeting", "meeting_id": "class-1", "title": "Meeting",
    }).await.unwrap();
    db::table("notebook_chunks").insert(values! {
        "notebook_id": 1_i64, "notebook_source_id": 1_i64, "position": 0_i64, "content": "Material",
    }).await.unwrap();
    let session = json!({"campus_session_token":"source-delete","_token":"csrf"});
    app.delete("/api/v1/notebooks/1/sources/1")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("message", "Sumber dihapus.");
    app.delete("/api/notebooks/1/sources/1")
        .header("x-csrf-token", "csrf")
        .with_session(session)
        .await
        .assert_status(404)
        .assert_json_path("message", "Sumber tidak ditemukan.");
    assert_eq!(db::table("notebook_chunks").count().await.unwrap(), 0);
    let dismissals = app::models::NotebookDismissal::query().get().await.unwrap();
    assert_eq!(dismissals.len(), 1);
    assert_eq!(dismissals[0].kind, "meeting");
    assert_eq!(dismissals[0].reference, "class-1");
}

#[laravel::test(app = app)]
async fn sources_validate_consent_and_advance_requested_readings_after_delete(app: Application) {
    use app::models::NotebookSource;
    use laravel::db::{self, values};
    use laravel::http::client::Attachment;

    let _disk = laravel::storage::fake("local").unwrap();
    seed_campus("source-ingest").await;
    let key = format!("portal_owner_{}", hash_sanctum_token("source-ingest"));
    laravel::cache::put(&key, "student_source_ingest", 1.hours())
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {
            "id": 1_i64, "owner_hash": "student_source_ingest", "title": "Reading",
        })
        .await
        .unwrap();
    let session = json!({"campus_session_token":"source-ingest","_token":"csrf"});
    let post = |path| {
        app.post(path)
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
    };
    post("/api/notebooks/1/sources")
        .json(json!({"type":"text","title":"Week 1"}))
        .await
        .assert_status(422)
        .assert_json_path("errors.content.0", "Isi catatan masih kosong.");
    post("/api/v1/notebooks/1/sources")
        .json(json!({"type":"text","title":"Week 1","content":"A note."}))
        .await
        .assert_status(201)
        .assert_json_path("data.sources.0.status", "ready");
    post("/api/notebooks/1/sources")
        .form([("type", "upload")])
        .attach(
            "file",
            Attachment::from_data("Lecture content.", "lecture.txt"),
        )
        .await
        .assert_status(403)
        .assert_json_path("reason", "ai_consent_required");
    post("/api/v1/ai-consent")
        .json(json!({"accept":true}))
        .await
        .assert_ok();
    let now = laravel::now().timestamp();
    for id in 2_i64..=5 {
        db::table("notebook_sources")
            .insert(values! {
                "id":id,"notebook_id":1_i64,"kind":"upload","title":"In flight",
                "status":"pending","queued_at":now,"updated_at":now,
            })
            .await
            .unwrap();
    }
    post("/api/v1/notebooks/1/sources")
        .form([("type", "upload")])
        .attach(
            "file",
            Attachment::from_data("Lecture content.", "lecture.txt"),
        )
        .await
        .assert_status(201)
        .assert_json_path("data.sources.0.waiting", true);
    app.delete("/api/notebooks/1/sources/2")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_ok();
    app.get("/api/v1/notebooks/1/sources/6/chunks")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.source.status", "ready")
        .assert_json_path("data.chunks.0.content", "Lecture content.");
    let upload = NotebookSource::find(6).await.unwrap().unwrap();
    let path = upload.disk_path.unwrap();
    app.delete("/api/notebooks/1/sources/6")
        .header("x-csrf-token", "csrf")
        .with_session(session)
        .await
        .assert_ok();
    assert!(
        !laravel::storage::disk("local")
            .unwrap()
            .exists(&path)
            .await
            .unwrap()
    );
}

#[laravel::test(app = app)]
async fn archived_source_import_filters_by_owner_and_can_retry_missing_blob(app: Application) {
    use laravel::db::{self, values};

    let _disk = laravel::storage::fake("local").unwrap();
    seed_campus("archive-import").await;
    let key = format!("portal_owner_{}", hash_sanctum_token("archive-import"));
    laravel::cache::put(&key, "student_import", 1.hours())
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {
            "id":1_i64,"owner_hash":"student_import","title":"Archive",
        })
        .await
        .unwrap();
    for (id, owner) in [(1_i64, "student_import"), (2, "student_other")] {
        db::table("portal_archived_files").insert(values! {
            "id":id,"owner_hash":owner,"kind":"modul","source_url":format!("https://portal.invalid/{id}"),
            "filename":"lecture.txt","mime":"text/plain","size":14_i64,"sha256":"abcdef","archived_at":laravel::now().timestamp(),
        }).await.unwrap();
    }
    let session = json!({"campus_session_token":"archive-import","_token":"csrf"});
    let post = |path| {
        app.post(path)
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
    };
    post("/api/ai-consent")
        .json(json!({"accept":true}))
        .await
        .assert_ok();
    post("/api/v1/notebooks/1/sources")
        .json(json!({"type":"archived_file","archived_file_ids":[2]}))
        .await
        .assert_status(422)
        .assert_json_path("message", "Berkas materi tidak ditemukan di arsipmu.");
    post("/api/notebooks/1/sources")
        .json(json!({"type":"archived_file","archived_file_ids":[1,2,1]}))
        .await
        .assert_status(201)
        .assert_json_path("data.sources.0.archived_file_id", 1)
        .assert_json_path("data.sources.0.error", "Berkas arsipnya sudah tidak ada.");
    laravel::storage::disk("local")
        .unwrap()
        .put("portal-archive/ab/abcdef", "Lecture notes.")
        .await
        .unwrap();
    post("/api/v1/notebooks/1/sources/1/retry")
        .await
        .assert_ok()
        .assert_json_path("data.source.status", "ready");
    assert_eq!(db::table("notebook_sources").count().await.unwrap(), 1);
}

#[laravel::test]
async fn automatic_source_waits_and_refunds_read_when_provider_rejects_model() {
    use laravel::db::{self, values};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "error":{"code":"model_not_found"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    let app = builder()
        .with_envs([
            ("NOTEBOOK_AI_PROVIDER", "openai".to_owned()),
            ("OPENAI_COMPATIBLE_API_KEY", "test-key".to_owned()),
            ("OPENAI_COMPATIBLE_MODEL", "test-model".to_owned()),
            ("OPENAI_COMPATIBLE_BASE_URL", format!("{}/v1", server.uri())),
            ("OPENAI_COMPATIBLE_IMAGE_INPUT", "true".to_owned()),
        ])
        .create();
    app.boot().await.unwrap();
    app.scope(async || {
        let _disk = laravel::storage::fake("local").unwrap();
        laravel::storage::disk("local").unwrap()
            .put("portal-archive/ab/abcdef", b"image".as_slice()).await.unwrap();
        seed_campus("auto-read").await;
        let owner = "student_auto_read";
        let owner_key = format!("portal_owner_{}", hash_sanctum_token("auto-read"));
        laravel::cache::put(&owner_key, owner, 1.hours()).await.unwrap();
        db::table("notebooks")
            .insert(values! {"id":1_i64,"owner_hash":owner,"kind":"course","title":"Course"})
            .await.unwrap();
        db::table("portal_archived_files").insert(values! {
            "id":1_i64,"owner_hash":owner,"kind":"modul","source_url":"https://portal.invalid/image",
            "filename":"slide.png","mime":"image/png","size":5_i64,"sha256":"abcdef","archived_at":laravel::now().timestamp(),
        }).await.unwrap();
        db::table("notebook_sources").insert(values! {
            "id":1_i64,"notebook_id":1_i64,"portal_archived_file_id":1_i64,
            "kind":"archived_file","status":"pending","title":"Slide","mime":"image/png",
        }).await.unwrap();
        let session = json!({"campus_session_token":"auto-read","_token":"csrf"});
        app.post("/api/ai-consent").header("x-csrf-token","csrf")
            .with_session(session.clone()).json(json!({"accept":true})).await.assert_ok();
        app.get("/api/v1/notebooks/1").with_session(session).await.assert_ok()
            .assert_json_path("data.sources.0.status","pending")
            .assert_json_path_where("data.sources.0.error", |value: String| value.contains("sedang tidak bisa dipakai"));
        let source = app::models::NotebookSource::find(1).await.unwrap().unwrap();
        assert!(source.queued_at.is_none());
        assert!(source.requested_at.is_none());
        let date = laravel::now().timestamp().to_zoned_datetime(jiff::tz::TimeZone::fixed(jiff::tz::offset(7))).date();
        assert_eq!(laravel::cache::get(&format!("notebook-reads:{owner}:{date}")).await.unwrap(), Some(0_u32));
    }).await;
    server.verify().await;
}

#[laravel::test(app = app)]
async fn notes_copy_text_and_quiz_practice_scores_server_side(app: Application) {
    use laravel::db::{self, values};

    seed_campus("notes-campus").await;
    let owner_key = format!("portal_owner_{}", hash_sanctum_token("notes-campus"));
    laravel::cache::put(&owner_key, "student_notes", 1.hours())
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {"id": 1_i64, "owner_hash": "student_notes", "title": "Study notes"})
        .await
        .unwrap();
    for (id, kind, content) in [
        (1_i64, "chat", "The answer"),
        (
            2,
            "quiz",
            r#"[{"answer_index":0},{"answer_index":1},{"answer_index":2}]"#,
        ),
    ] {
        db::table("notebook_messages").insert(values! {
            "id": id, "notebook_id": 1_i64, "role": "assistant", "kind": kind, "content": content,
        }).await.unwrap();
    }
    let session = json!({"campus_session_token":"notes-campus", "_token":"csrf"});
    app.post("/api/v1/notebooks/1/notes")
        .header("x-csrf-token", "csrf")
        .json(json!({"from_message_id":1}))
        .with_session(session.clone())
        .await
        .assert_status(201)
        .assert_json_path("data.message.content", "The answer")
        .assert_json_path("data.message.context.from_message_id", 1)
        .assert_json_path("data.message.pinned", true);
    app.patch("/api/notebooks/1/messages/3")
        .header("x-csrf-token", "csrf")
        .json(json!({"content":"Edited note","pinned":false}))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.message.content", "Edited note")
        .assert_json_path("data.message.pinned", false);
    app.patch("/api/v1/notebooks/1/messages/2")
        .header("x-csrf-token", "csrf")
        .json(json!({"practice":{"choices":[0,0,0],"flagged":[2],"score":30}}))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.message.content", "")
        .assert_json_path("data.message.context.practice.score", 1)
        .assert_json_path("data.message.context.practice.total", 2)
        .assert_json_path("data.message.context.practice.missed", vec![1]);
    app.post("/api/v1/notebooks/1/notes/3/source")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_status(201)
        .assert_json_path("data.source.status", "ready")
        .assert_json_path("data.source.title", "Edited note")
        .assert_json_path("data.source.summary", serde_json::Value::Null)
        .assert_json_path("data.message.context.note_source.id", 1);
    app.get("/api/notebooks/1/sources/1/chunks")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.chunks.0.content", "Edited note");
    app.post("/api/notebooks/1/notes/3/source")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_status(422)
        .assert_json_path("message", "Catatan ini sudah menjadi sumber. Hapus sumber lamanya dulu bila ingin memakai isi terbarunya.");
    app.delete("/api/v1/notebooks/1/messages/3")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("message", "Pesan dihapus.");
    app.patch("/api/notebooks/1/messages/3")
        .header("x-csrf-token", "csrf")
        .json(json!({"pinned":true}))
        .with_session(session)
        .await
        .assert_status(404)
        .assert_json_path("message", "Pesan tidak ditemukan.");
}

#[laravel::test(app = app)]
async fn review_import_grade_suspend_and_resume_across_prefixes(app: Application) {
    use laravel::db::{self, values};

    seed_campus("review-campus").await;
    let owner = "student_review";
    let owner_key = format!("portal_owner_{}", hash_sanctum_token("review-campus"));
    laravel::cache::put(&owner_key, owner, 1.hours())
        .await
        .unwrap();
    for (id, owner) in [(1_i64, owner), (2, "student_other")] {
        db::table("notebooks")
            .insert(values! {"id": id, "owner_hash": owner, "title": "Study notes"})
            .await
            .unwrap();
        db::table("notebook_messages")
            .insert(values! {
                "id": id, "notebook_id": id, "role": "assistant", "kind": "flashcards",
                "content": json!([{"front":"Term","back":"Definition"}]).to_string(),
            })
            .await
            .unwrap();
    }
    let session = json!({"campus_session_token":"review-campus", "_token":"csrf"});
    app.get("/api/notebooks/review?limit=0")
        .with_session(session.clone())
        .await
        .assert_status(422)
        .assert_json_path("errors.limit.0", "Jumlah kartu paling sedikit 1.");
    app.post("/api/notebooks/2/messages/2/review-cards")
        .header("x-csrf-token", "csrf")
        .json(json!({}))
        .with_session(session.clone())
        .await
        .assert_status(404)
        .assert_json_path("message", "Notebook tidak ditemukan.");
    for (prefix, code, imported, skipped) in [("/api/v1", 201, 1, 0), ("/api", 200, 0, 1)] {
        app.post(format!("{prefix}/notebooks/1/messages/1/review-cards"))
            .header("x-csrf-token", "csrf")
            .json(json!({}))
            .with_session(session.clone())
            .await
            .assert_status(code)
            .assert_json_path("data.imported", imported)
            .assert_json_path("data.skipped", skipped);
    }
    app.get("/api/v1/notebooks/review")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.cards.0.notebook_title", "Study notes")
        .assert_json_path("data.cards.0.front", "Term")
        .assert_json_path("data.cards.0.is_new", true)
        .assert_json_path("data.counts.due", 1);
    app.patch("/api/notebooks/review/1")
        .header("x-csrf-token", "csrf")
        .json(json!({"suspended":true}))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.card.suspended", true)
        .assert_json_path("data.counts.due", 0);
    app.post("/api/v1/notebooks/review/1")
        .header("x-csrf-token", "csrf")
        .json(json!({"grade":"bisa"}))
        .with_session(session.clone())
        .await
        .assert_status(422)
        .assert_json_path(
            "message",
            "Kartu ini sedang ditahan. Aktifkan lagi dulu untuk mengulasnya.",
        );
    app.post("/api/notebooks/review/resume")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.resumed", 1)
        .assert_json_path("data.counts.due", 1);
    app.post("/api/v1/notebooks/review/1")
        .header("x-csrf-token", "csrf")
        .json(json!({"grade":"bisa"}))
        .with_session(session)
        .await
        .assert_ok()
        .assert_json_path("data.card.is_new", false)
        .assert_json_path("data.card.reps", 1)
        .assert_json_path("data.counts.due", 0);
}

#[laravel::test(app = app)]
async fn consent_requires_a_live_campus_session_on_both_prefixes(app: Application) {
    for prefix in ["/api", "/api/v1"] {
        app.get(format!("{prefix}/ai-consent"))
            .await
            .assert_status(401)
            .assert_json_path("status", "error")
            .assert_json_path(
                "message",
                "Sesi kampus tidak ditemukan. Silakan masuk lagi.",
            )
            .assert_json_path("meta.campus_session_valid", false);
        app.get(format!("{prefix}/ai-settings"))
            .with_session(json!({"campus_session_token": "ended"}))
            .await
            .assert_status(401)
            .assert_json_path("message", "Sesi kampus sudah berakhir. Silakan masuk lagi.")
            .assert_json_path("meta.campus_session_valid", false);
    }
}

#[laravel::test(app = app)]
async fn consent_validates_the_choice_and_supports_provider_conflict_and_withdrawal(
    app: Application,
) {
    seed_campus("campus").await;
    let session = json!({"campus_session_token": "campus", "_token": "csrf"});
    app.get("/api/v1/ai-consent")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.consent.granted", false)
        .assert_json_path("data.consent.consent_key", "gemini:free");
    app.post("/api/v1/ai-consent")
        .header("x-csrf-token", "csrf")
        .json(json!({"accept":false}))
        .with_session(session.clone())
        .await
        .assert_status(422)
        .assert_json_path(
            "errors.accept.0",
            "Centang persetujuan dulu sebelum mengaktifkan AI Notebook.",
        );
    app.post("/api/v1/ai-consent")
        .header("x-csrf-token", "csrf")
        .json(json!({"accept":true,"consent_key":"anthropic"}))
        .with_session(session.clone())
        .await
        .assert_status(409)
        .assert_json_path("data.consent.granted", false);
    app.post("/api/v1/ai-consent")
        .header("x-csrf-token", "csrf")
        .json(json!({"accept":true,"consent_key":"gemini:free"}))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.consent.granted", true);
    app.get("/api/ai-consent")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.consent.granted", true);
    app.delete("/api/v1/ai-consent")
        .header("x-csrf-token", "csrf")
        .with_session(session)
        .await
        .assert_ok()
        .assert_json_path("data.consent.granted", false)
        .assert_json_path_where("data.consent.withdrawn_at", |value: String| {
            value.ends_with('Z')
        });
}

#[laravel::test(app = app)]
async fn settings_hide_keys_and_update_consent_when_the_provider_changes(app: Application) {
    use laravel::{db, db::col};
    seed_campus("campus").await;
    let session = json!({"campus_session_token":"campus", "_token":"csrf"});
    app.put("/api/v1/ai-settings").header("x-csrf-token", "csrf").json(json!({"openai_base_url":"https://127.0.0.1/v1"})).with_session(session.clone()).await
        .assert_status(422).assert_json_path("errors.openai_base_url.0", "Alamat layanan harus HTTPS dan bisa dijangkau dari internet (bukan localhost atau jaringan lokal).");
    app.put("/api/v1/ai-settings")
        .header("x-csrf-token", "csrf")
        .json(json!({"provider":"anthropic","anthropic_api_key":"test-secret-last"}))
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.settings.effective.provider", "anthropic")
        .assert_json_path("data.settings.effective.key_source", "own")
        .assert_json_path(
            "data.settings.providers.anthropic.key_preview",
            "••••••••last",
        )
        .assert_json_path("data.consent.consent_key", "anthropic");
    let stored = db::table("notebook_ai_settings")
        .pluck::<String>(col("anthropic_api_key"))
        .await
        .unwrap();
    assert_eq!(
        laravel::crypt::decrypt_string(&stored[0]).unwrap(),
        "test-secret-last"
    );
    app.get("/api/ai-consent")
        .with_session(session.clone())
        .await
        .assert_ok()
        .assert_json_path("data.consent.consent_key", "anthropic");
    app.delete("/api/v1/ai-settings")
        .header("x-csrf-token", "csrf")
        .with_session(session)
        .await
        .assert_ok()
        .assert_json_path("data.settings.providers.anthropic.has_key", false)
        .assert_json_path("data.consent.consent_key", "gemini:free");
}

#[laravel::test(app = app)]
async fn chat_revalidates_a_saved_custom_endpoint_before_sending(app: Application) {
    use laravel::db::{self, values};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"finish_reason":"stop","message":{"content":"Should not be sent"}}]
        })))
        .expect(0)
        .mount(&server)
        .await;
    seed_campus("saved-endpoint").await;
    let owner = "student_saved_endpoint";
    let owner_key = format!("portal_owner_{}", hash_sanctum_token("saved-endpoint"));
    laravel::cache::put(&owner_key, owner, 1.hours())
        .await
        .unwrap();
    db::table("notebook_ai_settings")
        .insert(values! {
            "owner_hash":owner,"provider":"openai","openai_model":"test-model",
            "openai_api_key":laravel::crypt::encrypt_string("test-key").unwrap(),
            "openai_base_url":format!("{}/v1", server.uri()),
        })
        .await
        .unwrap();
    db::table("notebooks")
        .insert(values! {"id":1_i64,"owner_hash":owner,"title":"Course"})
        .await
        .unwrap();
    db::table("notebook_sources")
        .insert(values! {
            "id":1_i64,"notebook_id":1_i64,"kind":"text","status":"ready","title":"Source",
        })
        .await
        .unwrap();
    db::table("notebook_chunks").insert(values! {
        "notebook_id":1_i64,"notebook_source_id":1_i64,"position":0_i64,"content":"Course material.",
    }).await.unwrap();
    let session = json!({"campus_session_token":"saved-endpoint","_token":"csrf"});
    app.post("/api/ai-consent")
        .header("x-csrf-token", "csrf")
        .with_session(session.clone())
        .json(json!({"accept":true}))
        .await
        .assert_ok();
    for scheme in ["http", "https"] {
        db::table("notebook_ai_settings")
            .filter(db::col("owner_hash").eq(owner))
            .update(values! {"openai_base_url":format!("{scheme}://{}/v1",server.address())})
            .await
            .unwrap();
        app.post("/api/v1/notebooks/1/messages")
            .header("x-csrf-token", "csrf")
            .with_session(session.clone())
            .json(json!({"question":"Explain the course material"}))
            .await
            .assert_status(503)
            .assert_json_path("data.ai_status", "model_misconfigured");
    }
    server.verify().await;
}

#[laravel::test(app = app)]
async fn expo_bearer_session_can_read_consent(app: Application) {
    use laravel::db::{self, values};
    seed_campus("bearer-campus").await;
    let id = "A".repeat(40);
    laravel::cache::put(
        &format!("portal-mobile-session:{id}"),
        json!({
            "campus_session_token": "bearer-campus",
        })
        .to_string(),
        1.hours(),
    )
    .await
    .unwrap();
    db::table("portal_mobile_sessions")
        .insert(values! {
            "id": 1_i64, "session_id": id,
        })
        .await
        .unwrap();
    db::table("personal_access_tokens")
        .insert(values! {
            "id": 1_i64, "name": "expo-test", "tokenable_type": r"App\Models\PortalMobileSession",
            "tokenable_id": 1_i64, "token": hash_sanctum_token("expo-test-token"),
        })
        .await
        .unwrap();
    app.get("/api/v1/ai-consent")
        .header("Authorization", "Bearer 1|expo-test-token")
        .await
        .assert_ok()
        .assert_header_missing("set-cookie")
        .assert_json_path("data.consent.granted", false);
}

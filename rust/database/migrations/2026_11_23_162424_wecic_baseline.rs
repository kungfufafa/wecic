use laravel::db::{Driver, Transaction};

const TABLES: [&str; 25] = [
    "users",
    "password_reset_tokens",
    "sessions",
    "cache",
    "cache_locks",
    "jobs",
    "job_batches",
    "failed_jobs",
    "exam_submission_records",
    "portal_notifications",
    "portal_archive_versions",
    "portal_offline_accounts",
    "portal_archived_files",
    "notebooks",
    "notebook_sources",
    "notebook_chunks",
    "notebook_messages",
    "portal_outbox_items",
    "notebook_dismissals",
    "portal_mobile_sessions",
    "portal_push_tokens",
    "personal_access_tokens",
    "notebook_ai_consents",
    "notebook_review_cards",
    "notebook_ai_settings",
];

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // A fully migrated PHP database already has the baseline. Never rebuild its tables.
    let mut present = 0;
    for table in TABLES {
        present += usize::from(tx.schema().has_table(table).await?);
    }
    if present == TABLES.len() {
        return Ok(());
    }
    if present != 0 {
        return Err(std::io::Error::other(
            "Incomplete wecic schema: finish the PHP migrations before applying the Rust baseline",
        )
        .into());
    }

    let mysql = matches!(tx.driver(), Driver::MySql | Driver::MariaDb);
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.timestamp("email_verified_at").nullable();
            table.string("password");
            table.remember_token();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("password_reset_tokens", |table| {
            table.string("email").primary();
            table.string("token");
            table.timestamp("created_at").nullable();
        })
        .await?;

    tx.schema()
        .create("sessions", |table| {
            table.string("id").primary();
            table.foreign_id("user_id").nullable().index();
            table.string("ip_address").length(45).nullable();
            table.text("user_agent").nullable();
            table.long_text("payload");
            table.integer("last_activity").index();
        })
        .await?;

    tx.schema()
        .create("cache", |table| {
            table.string("key").primary();
            table.medium_text("value");
            table.integer("expiration");
        })
        .await?;

    tx.schema()
        .create("cache_locks", |table| {
            table.string("key").primary();
            table.string("owner");
            table.integer("expiration");
        })
        .await?;

    tx.schema()
        .create("jobs", |table| {
            table.id();
            table.string("queue").index();
            table.long_text("payload");
            table.tiny_integer("attempts").unsigned();
            table.integer("reserved_at").unsigned().nullable();
            table.integer("available_at").unsigned();
            table.integer("created_at").unsigned();
        })
        .await?;

    tx.schema()
        .create("job_batches", |table| {
            table.string("id").primary();
            table.string("name");
            table.integer("total_jobs");
            table.integer("pending_jobs");
            table.integer("failed_jobs");
            table.long_text("failed_job_ids");
            table.medium_text("options").nullable();
            table.integer("cancelled_at").nullable();
            table.integer("created_at");
            table.integer("finished_at").nullable();
        })
        .await?;

    tx.schema()
        .create("failed_jobs", |table| {
            table.id();
            table.string("uuid").unique();
            table.text("connection");
            table.text("queue");
            table.long_text("payload");
            table.long_text("exception");
            table.timestamp("failed_at").use_current();
        })
        .await?;

    tx.schema()
        .create("exam_submission_records", |table| {
            table.id();
            table.string("username").nullable().index();
            table.big_integer("exam_id").unsigned().index();
            table.string("record_key").nullable();
            table
                .big_integer("submission_id")
                .unsigned()
                .nullable()
                .index();
            table.string("file_url").nullable();
            table.string("file_name").nullable();
            table.string("delete_url").nullable();
            table.string("uploaded_at_label").nullable();
            table.string("exam_type").nullable();
            table.string("description").nullable();
            table.string("source").default("detail");
            table.json("metadata").nullable();
            table.timestamp("last_seen_at").nullable().index();
            table.timestamps();
            table.unique("record_key");
        })
        .await?;

    tx.schema()
        .create("portal_notifications", |table| {
            table.id();
            table.string("owner_hash").length(64);
            table.string("type").length(64);
            table.string("dataset").length(64).nullable();
            table.string("record_key").nullable();
            table.string("dedupe_key").length(64);
            table.string("title");
            table.text("body").nullable();
            table.string("url").length(512).nullable();
            table.string("urgency").length(16).default("info");
            table.timestamp("created_at").nullable();
            table.timestamp("read_at").nullable();
            table.unique(["owner_hash", "dedupe_key"]);
            table.index(["owner_hash", "read_at"]);
            table.index(["owner_hash", "id"]);
            table.index("created_at");
        })
        .await?;

    tx.schema()
        .create("portal_archive_versions", |table| {
            table.id();
            table.string("owner_hash").length(64);
            table.string("dataset").length(64);
            table.string("params_hash").length(32);
            table.json("params").nullable();
            table.string("subject").nullable();
            table.string("content_hash").length(64);
            table.integer("sighting").unsigned().default(0);
            table.long_text("payload");
            table.string("status").length(16).default("trusted");
            table.json("findings").nullable();
            table.timestamp("first_seen_at").nullable();
            table.timestamp("last_seen_at").nullable();
            table.integer("seen_count").unsigned().default(1);
            table.timestamp("trusted_at").nullable();
            table.timestamp("resolved_at").nullable();
            table.timestamps();
            table
                .index(["owner_hash", "dataset", "params_hash", "trusted_at"])
                .name("portal_archive_versions_trusted_index");
            table.index(["owner_hash", "status"]);
            table
                .unique([
                    "owner_hash",
                    "dataset",
                    "params_hash",
                    "content_hash",
                    "sighting",
                ])
                .name("portal_archive_versions_content_unique");
        })
        .await?;

    tx.schema()
        .create("portal_offline_accounts", |table| {
            table.id();
            table.string("owner_hash").length(64).unique();
            table.string("password_hash");
            table.text("user_info").nullable();
            table.text("credentials").nullable();
            table.timestamp("credentials_rejected_at").nullable();
            table.timestamp("background_sync_enabled_at").nullable();
            table.timestamp("last_online_login_at").use_current();
            table.timestamp("last_offline_login_at").nullable();
            table.timestamp("last_background_sync_at").nullable();
            table
                .string("last_background_sync_status")
                .length(16)
                .nullable();
            table
                .string("last_background_sync_error")
                .length(500)
                .nullable();
            table.timestamp("last_course_sync_at").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("portal_archived_files", |table| {
            table.id();
            table.string("owner_hash").length(64);
            table.string("course_key").length(64).nullable();
            table.string("course_name").nullable();
            table.string("meeting_id").length(32).nullable();
            table.small_integer("meeting_number").unsigned().nullable();
            table.string("kind").length(16);
            table.string("title").nullable();
            table.string("source_url").length(512);
            table.string("filename");
            table.string("mime").length(127);
            table.big_integer("size").unsigned();
            table.string("sha256").length(64);
            let archived_at = table.timestamp("archived_at");
            if mysql {
                archived_at.use_current();
            }
            table.timestamps();
            table.unique(["owner_hash", "source_url"]);
            table.index(["owner_hash", "course_key"]);
            table.index("sha256");
        })
        .await?;

    tx.schema()
        .create("notebooks", |table| {
            table.id();
            table.string("owner_hash").length(64).index();
            table.string("title");
            table.string("kind").length(16).default("custom");
            table.string("course_key").length(64).nullable();
            table.string("course_name").nullable();
            table.string("course_code").length(32).nullable();
            table.string("lecturer_name").nullable();
            table.json("class_params").nullable();
            table.json("context_source_ids").nullable();
            table.timestamps();
            table.index(["owner_hash", "course_key"]);
        })
        .await?;

    tx.schema()
        .create("notebook_sources", |table| {
            table.id();
            table
                .foreign_id("notebook_id")
                .constrained()
                .cascade_on_delete();
            table.string("kind").length(16);
            table
                .foreign_id("portal_archived_file_id")
                .nullable()
                .constrained()
                .null_on_delete();
            table.string("archived_source_url").length(512).nullable();
            table.string("meeting_id").length(64).nullable();
            table.small_integer("meeting_number").unsigned().nullable();
            table.string("title");
            table.string("mime").length(127).nullable();
            table.string("disk_path").nullable();
            table.string("status").length(16).default("pending");
            table.string("error").nullable();
            table.text("summary").nullable();
            table.json("topics").nullable();
            table.json("suggested_questions").nullable();
            table.integer("char_count").unsigned().default(0);
            table.small_integer("page_count").unsigned().nullable();
            table.boolean("truncated").default(false);
            table.timestamp("queued_at").nullable();
            table.timestamp("requested_at").nullable();
            table.timestamps();
            table.index(["notebook_id", "meeting_id"]);
            table.index(["notebook_id", "archived_source_url"]);
            table.index("portal_archived_file_id");
        })
        .await?;

    tx.schema()
        .create("notebook_chunks", |table| {
            table.id();
            table
                .foreign_id("notebook_source_id")
                .constrained()
                .cascade_on_delete();
            table
                .foreign_id("notebook_id")
                .constrained()
                .cascade_on_delete();
            table.integer("position").unsigned();
            table.small_integer("page").unsigned().nullable();
            table.text("content");
            table.index(["notebook_id", "notebook_source_id", "position"]);
            table.index(["notebook_source_id", "position"]);
        })
        .await?;

    tx.schema()
        .create("notebook_messages", |table| {
            table.id();
            table
                .foreign_id("notebook_id")
                .constrained()
                .cascade_on_delete();
            table.string("role").length(16);
            table.string("kind").length(32).default("chat");
            table.long_text("content");
            table.json("citations").nullable();
            table.json("context").nullable();
            table.boolean("pinned").default(false);
            table.timestamps();
            table.index(["notebook_id", "id"]);
        })
        .await?;

    tx.schema()
        .create("portal_outbox_items", |table| {
            table.id();
            table.string("owner_hash").length(64);
            table.string("action").length(32);
            table.text("payload");
            table.string("file_path").length(512).nullable();
            table.string("subject").nullable();
            table.timestamp("deadline_at").nullable();
            table.string("status").length(16).default("queued");
            table.string("credential_hash").nullable();
            table.timestamp("confirmed_at").nullable();
            table.small_integer("attempts").unsigned().default(0);
            table.string("last_error").length(500).nullable();
            table.timestamp("sent_at").nullable();
            table.timestamps();
            table.index(["owner_hash", "status"]);
            table.index(["status", "deadline_at"]);
        })
        .await?;

    tx.schema()
        .create("notebook_dismissals", |table| {
            table.id();
            table
                .foreign_id("notebook_id")
                .constrained()
                .cascade_on_delete();
            table.string("kind").length(16);
            table.string("reference").length(512);
            table.timestamps();
            table.unique(["notebook_id", "kind", "reference"]);
        })
        .await?;

    tx.schema()
        .create("portal_mobile_sessions", |table| {
            table.id();
            table.string("session_id").unique();
            table.string("device_name").length(100).nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("portal_push_tokens", |table| {
            table.id();
            table.string("owner_hash").length(64).index();
            table.string("token").unique();
            table.string("platform").length(16).nullable();
            table
                .foreign_id("portal_mobile_session_id")
                .nullable()
                .constrained()
                .null_on_delete();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("personal_access_tokens", |table| {
            table.id();
            table.morphs("tokenable");
            table.text("name");
            table.string("token").length(64).unique();
            table.text("abilities").nullable();
            table.timestamp("last_used_at").nullable();
            table.timestamp("expires_at").nullable().index();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("notebook_ai_consents", |table| {
            table.id();
            table.string("owner_hash").length(64).unique();
            table.string("provider").nullable();
            table.timestamp("granted_at").nullable();
            table.timestamp("withdrawn_at").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("notebook_review_cards", |table| {
            table.id();
            table
                .foreign_id("notebook_id")
                .constrained()
                .cascade_on_delete();
            table
                .foreign_id("notebook_message_id")
                .nullable()
                .constrained()
                .null_on_delete();
            table.small_integer("item_index").unsigned().nullable();
            table.text("front");
            table.text("back");
            table.json("citations").nullable();
            table.string("topic").length(120).nullable();
            table.small_integer("meeting_number").unsigned().nullable();
            table.timestamp("due_at").use_current();
            table.small_integer("interval_days").unsigned().default(0);
            table.decimal("ease", 4, 2).default(2.5);
            table.integer("reps").unsigned().default(0);
            table.integer("lapses").unsigned().default(0);
            table.timestamp("first_reviewed_at").nullable();
            table.timestamp("last_reviewed_at").nullable();
            table.boolean("suspended").default(false);
            table.timestamps();
            table.index(["notebook_id", "due_at"]);
            table.unique(["notebook_message_id", "item_index"]);
        })
        .await?;

    tx.schema()
        .create("notebook_ai_settings", |table| {
            table.id();
            table.string("owner_hash").unique();
            table.string("provider").length(32).nullable();
            table.text("gemini_api_key").nullable();
            table.text("anthropic_api_key").nullable();
            table.text("openai_api_key").nullable();
            table.string("openai_base_url").length(2048).nullable();
            table.string("openai_model").nullable();
            table.timestamps();
        })
        .await?;
    Ok(())
}

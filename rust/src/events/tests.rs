use super::*;
use laravel::broadcast;
use serde_json::json;

macro_rules! assert_wire_contract {
    ($event:ident, $name:literal, $payload:expr) => {{
        let payload = $payload;
        let broadcasts = broadcast::fake();
        $event::new("browser42", payload.as_object().unwrap().clone())
            .dispatch()
            .await
            .unwrap();

        let records = broadcasts.broadcasted::<$event>();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].channels, ["private-portal.session.browser42"]);
        assert_eq!(records[0].name, $name);
        assert_eq!(records[0].payload, payload);
        assert!(!records[0].queued);
    }};
}

fn with_metadata(payload: Value) -> Value {
    let mut payload = payload.as_object().unwrap().clone();
    payload.insert("occurred_at".into(), json!("2026-02-01T12:00:00.000000Z"));
    payload.insert("session_fingerprint".into(), json!("0123456789abcdef"));
    Value::Object(payload)
}

#[laravel::test(app = crate::testing::create)]
async fn data_invalidation_wire_contract() {
    assert_wire_contract!(
        PortalDataInvalidated,
        "portal.data.invalidated",
        with_metadata(json!({
            "cache_keys": ["/api/dashboard"],
            "sync_keys": ["dashboard"],
            "message": "Data diperbarui",
            "urgency": "info"
        }))
    );
}

#[laravel::test(app = crate::testing::create)]
async fn notification_wire_contract() {
    assert_wire_contract!(
        PortalNotificationSent,
        "portal.notification",
        with_metadata(json!({
            "id": 42, "type": "announcement", "dataset": "announcements",
            "title": "Pengumuman", "body": null, "url": "/announcements",
            "urgency": "info", "created_at": "2026-02-01T12:00:00.000000Z",
            "read_at": null, "is_read": false, "message": "Pengumuman",
            "unread_count": 1, "cache_keys": ["/api/notifications"], "sync_keys": []
        }))
    );
}

#[laravel::test(app = crate::testing::create)]
async fn session_notice_wire_contract() {
    assert_wire_contract!(
        PortalSessionNoticeSent,
        "portal.session.notice",
        with_metadata(json!({
            "status": "expired",
            "message": "Sesi berakhir",
            "urgency": "warning"
        }))
    );
}

#[laravel::test(app = crate::testing::create)]
async fn sync_status_wire_contract() {
    assert_wire_contract!(
        PortalSyncStatusUpdated,
        "portal.sync.status",
        with_metadata(json!({
            "status": "connecting",
            "message": "Menghubungkan",
            "cache_keys": [],
            "sync_keys": [],
            "urgency": "info"
        }))
    );
}

#[laravel::test(app = crate::testing::create)]
async fn upload_progress_wire_contract() {
    assert_wire_contract!(
        PortalUploadProgressed,
        "portal.upload.progress",
        with_metadata(json!({
            "operation_id": "upload-1",
            "status": "portal_uploading",
            "message": "Mengunggah",
            "detail": null,
            "next_step": null,
            "percent": 50,
            "cache_keys": [],
            "sync_keys": [],
            "urgency": "info"
        }))
    );
}

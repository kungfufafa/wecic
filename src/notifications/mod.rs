mod actions;
mod diff;
mod expo;
mod legacy_keys;
mod metrics;
mod payload;
pub mod persistence;
mod reminders;

use std::collections::BTreeMap;

use laravel::time::civil::Date;
use serde::Serialize;
use serde_json::Value;

pub use actions::{
    ActionCenter, ActionCounts, ActionItem, ActionMeta, ActionSource, QUEUED_SOURCES, SOURCES,
    action_center,
};
pub use diff::{Baseline, NotificationHistory, Rekey, SnapshotChanges, snapshot_changes};
pub use expo::{Delivery, ExpoPush, PendingReceipt, PushError, Rejection};
pub use metrics::dashboard_metrics;
pub use payload::{NotificationPayload, StoredNotification, Urgency};
pub use reminders::{
    AwayReminders, FollowUp, attendance_reminders, deadline_reminders, follow_up,
    schedule_away_reminders,
};

pub type Snapshots = BTreeMap<String, Snapshot>;

#[derive(Debug, Default)]
pub struct Snapshot {
    pub data: Option<Value>,
    pub status: SnapshotStatus,
    pub synced_at: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotStatus {
    #[default]
    Missing,
    Synced,
    Syncing,
    Pending,
    Failed,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ready,
    Syncing,
    Pending,
    Failed,
    Missing,
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        _ => String::new(),
    }
}

fn date(value: &Value) -> Option<Date> {
    let text = value.as_str()?;
    if text.len() != 10
        || text.as_bytes().get(4) != Some(&b'-')
        || text.as_bytes().get(7) != Some(&b'-')
    {
        return None;
    }
    text.parse().ok()
}

fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
}

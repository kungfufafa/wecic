use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{SnapshotStatus, Snapshots, Status, numeric, rows};

pub fn dashboard_metrics(reads: &Snapshots) -> Value {
    let sources = ["grades", "krs", "payments", "skkm"];
    let mut meta = BTreeMap::new();
    let mut pending = Vec::new();
    let mut syncing = Vec::new();
    let (mut values, mut statuses) = ([&Value::Null; 4], [Status::Pending; 4]);
    for (index, source) in sources.into_iter().enumerate() {
        let read = reads.get(source);
        let data = read
            .and_then(|read| read.data.as_ref())
            .filter(|data| !data.is_null());
        let status = match (data.is_some(), read.map(|read| read.status)) {
            (false, Some(SnapshotStatus::Failed)) => Status::Failed,
            (false, _) => Status::Pending,
            (true, Some(SnapshotStatus::Syncing)) => Status::Syncing,
            (true, _) => Status::Ready,
        };
        values[index] = data.unwrap_or(&Value::Null);
        statuses[index] = status;
        if status == Status::Pending {
            pending.push(source);
        }
        if status == Status::Syncing {
            syncing.push(source);
        }
        meta.insert(
            source,
            json!({"status":status,"synced_at":read.and_then(|read| read.synced_at.as_deref())}),
        );
    }
    let [grades, krs, payments, skkm] = values;
    let summary = &grades["summary"];
    let ipk = summary["ipk"].as_f64();
    let mut ipk_status = tile_status(statuses[0], ipk.is_some());
    if ipk_status == "unavailable"
        && (grades["found"].as_bool() == Some(false)
            || summary["computed"]["course_count"].as_i64() == Some(0))
    {
        ipk_status = "empty";
    }
    let passed = summary["sks_passed"].as_i64();
    let progress = &summary["progress"];
    let krs_found = krs["found"].as_bool() == Some(true)
        && (krs["totals"].is_object() || krs["totals"].is_array());
    let skkm_found = skkm["found"].as_bool() == Some(true);
    let skkm_summary = if skkm_found {
        &skkm["summary"]
    } else {
        &Value::Null
    };
    let valid = skkm_summary["valid_points"].as_number();
    let bills = if payments.is_null() {
        json!({"status":statuses[2],"has_outstanding":null,"total_amount":null,"total_amount_label":null,"count":null})
    } else {
        bills(payments)
    };
    json!({
        "ipk": {"value":ipk,"source":ipk.and(summary["source"].as_str().filter(|source| matches!(*source, "official" | "computed"))),
            "predicate_estimate":ipk.and(summary["predicate_estimate"].as_str()),"status":ipk_status},
        "sks_passed": {"value":passed,"conversion_sks":passed.and(summary["conversion_sks"].as_i64()),
            "target_sks":passed.and(progress["target_sks"].as_i64()),"remaining_sks":passed.and(progress["remaining_sks"].as_i64()),
            "progress_percent":passed.and(numeric(&progress["progress_percent"])),"status":tile_status(statuses[0], passed.is_some())},
        "sks_current": {"value":krs_found.then(|| numeric(&krs["totals"]["sks"]).unwrap_or_default() as i64),
            "courses":krs_found.then(|| numeric(&krs["totals"]["courses"]).unwrap_or_default() as i64),"status":tile_status(statuses[1], krs_found)},
        "bills": bills,
        "skkm": {"valid_points":valid,"required_points":skkm_found.then(|| skkm["stats"]["required_points"].as_number()).flatten(),
            "remaining_points":skkm_summary["remaining_points"].as_number(),"progress_percent":numeric(&skkm_summary["progress_percent"]),
            "is_met":skkm_found.then(|| skkm["graduation_status"]["is_met"].as_bool()).flatten(),"status":tile_status(statuses[3], valid.is_some())},
        "sources":meta,"pending_sources":pending,"syncing_sources":syncing,
    })
}

pub(super) fn bills(payments: &Value) -> Value {
    let summary = &payments["outstanding_summary"];
    let Some(status @ ("clear" | "outstanding")) = summary["status"].as_str() else {
        return json!({"status":"unknown","has_outstanding":null,"total_amount":null,"total_amount_label":null,"count":null});
    };
    let count = summary["count"].as_i64().unwrap_or_else(|| {
        rows(&payments["outstanding_bills"])
            .filter(|bill| bill.is_object())
            .count() as i64
    });
    json!({"status":status,"has_outstanding":status=="outstanding","total_amount":summary["total_amount"].as_i64(),
        "total_amount_label":summary["total_amount_label"].as_str(),"count":count})
}

fn tile_status(status: Status, has_value: bool) -> &'static str {
    match status {
        Status::Pending => "pending",
        Status::Failed => "failed",
        _ if has_value => "ready",
        _ => "unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::Snapshot;

    #[test]
    fn separates_empty_unknown_and_pending_from_real_zero() {
        let reads = Snapshots::from([
            (
                "grades".into(),
                Snapshot {
                    data: Some(
                        json!({"found":true,"summary":{"computed":{"course_count":0},"sks_passed":0,"progress":{"progress_percent":"0"}}}),
                    ),
                    status: SnapshotStatus::Syncing,
                    ..Default::default()
                },
            ),
            (
                "payments".into(),
                Snapshot {
                    status: SnapshotStatus::Failed,
                    ..Default::default()
                },
            ),
            (
                "skkm".into(),
                Snapshot {
                    data: Some(
                        json!({"found":true,"summary":{"valid_points":0,"remaining_points":20}}),
                    ),
                    ..Default::default()
                },
            ),
        ]);
        let metrics = dashboard_metrics(&reads);
        assert_eq!(metrics["ipk"]["status"], "empty");
        assert_eq!(metrics["sks_passed"]["value"], 0);
        assert_eq!(metrics["sks_passed"]["progress_percent"], 0.0);
        assert_eq!(metrics["sks_current"]["value"], Value::Null);
        assert_eq!(metrics["pending_sources"], json!(["krs"]));
        assert_eq!(metrics["syncing_sources"], json!(["grades"]));
        assert_eq!(metrics["bills"]["status"], "failed");
        assert_eq!(metrics["skkm"]["valid_points"], 0);
        assert_eq!(
            bills(&json!({"outstanding_bills":[{"amount":123}]}))["total_amount"],
            Value::Null
        );
        assert_eq!(
            bills(&json!({"outstanding_summary":{"status":"clear","total_amount":0}}))["total_amount"],
            0
        );
    }
}

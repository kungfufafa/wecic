use std::cmp::Reverse;

use chrono::Timelike;

use super::*;
use crate::notifications::{self, Snapshot, SnapshotStatus};

pub(crate) async fn action_items(request: Request) -> Response {
    handle(&request, "Gagal menyusun pusat tindakan", async |context| {
        let mut snapshots = notifications::Snapshots::new();
        for source in notifications::SOURCES {
            let read = if notifications::QUEUED_SOURCES.contains(&source) {
                context.secondary(source, Value::Null).await?
            } else {
                context.peek(source, Value::Null).await?
            };
            let status = match read.meta["status"].as_str() {
                Some("syncing") => SnapshotStatus::Syncing,
                Some("pending") => SnapshotStatus::Pending,
                Some("failed") => SnapshotStatus::Failed,
                Some("offline") => SnapshotStatus::Offline,
                _ if read.data.is_some() => SnapshotStatus::Synced,
                _ => SnapshotStatus::Missing,
            };
            snapshots.insert(
                source.into(),
                Snapshot {
                    status,
                    data: read.data,
                    synced_at: read.meta["synced_at"].as_str().map(str::to_owned),
                },
            );
        }
        let center = notifications::action_center(
            &snapshots,
            &laravel::now(),
            crate::demo::Mode::current().is_some(),
            "/login",
        );
        Ok(success(
            "Action items retrieved successfully",
            json!({"data":{"items":center.items,"counts":center.counts}}),
            json!(center.meta),
        ))
    })
    .await
}

pub(crate) async fn dashboard(request: Request) -> Response {
    handle(&request, "Gagal memuat dashboard", async |context| {
        let read = context.read("dashboard", Value::Null).await?;
        let mut data = read.data.unwrap_or_default();
        if !rows(&data["classes_summary"]["today_classes"]).is_empty() {
            let params = json!({"section":"attendance"});
            let attendance = context
                .secondary("dashboard", params)
                .await
                .unwrap_or_else(|_| DatasetRead {
                    data: None,
                    meta: json!({"status":"failed"}),
                });
            attach_attendance(&mut data["classes_summary"], attendance);
        }
        if let Some(session) = PortalSession::of(&request)
            && data["user_info"].is_object()
        {
            let mut current = session
                .get::<Value>("campus_user_info")
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if ["name", "nama"]
                .iter()
                .all(|name| current[name].as_str().is_none_or(str::is_empty))
            {
                current
                    .as_object_mut()
                    .unwrap()
                    .extend(data["user_info"].as_object().unwrap().clone());
                session.put("campus_user_info", current)?;
            }
        }
        let sources = ["portal_context", "grades", "krs", "payments", "skkm"];
        let mut reads = std::collections::BTreeMap::new();
        for source in sources {
            reads.insert(source, context.secondary(source, Value::Null).await?);
        }
        data["portal_context"] = json!(reads["portal_context"].data);
        data["metrics"] = metrics(&reads);
        data["pending_sources"] = json!(
            sources
                .into_iter()
                .filter(|source| reads[source].data.is_none()
                    && reads[source].meta["status"] == "pending")
                .collect::<Vec<_>>()
        );
        Ok(success(
            "Dashboard data retrieved successfully",
            json!({"data":data}),
            read.meta,
        ))
    })
    .await
}

fn metrics(reads: &std::collections::BTreeMap<&str, DatasetRead>) -> Value {
    let names = ["grades", "krs", "payments", "skkm"];
    let status = |name: &str| match (
        reads[name].data.is_some(),
        reads[name].meta["status"].as_str(),
    ) {
        (false, Some("failed")) => "failed",
        (false, _) => "pending",
        (true, Some("syncing")) => "syncing",
        _ => "ready",
    };
    let tile_status = |name: &str, value: bool| match status(name) {
        state @ ("pending" | "failed") => state,
        _ if value => "ready",
        _ => "unavailable",
    };
    let data = |name: &str| reads[name].data.as_ref().unwrap_or(&Value::Null);
    let sources: serde_json::Map<_, _> = names
        .iter()
        .map(|name| {
            (
                name.to_string(),
                json!({"status":status(name),"synced_at":reads[name].meta["synced_at"]}),
            )
        })
        .collect();
    let grades = data("grades");
    let krs = data("krs");
    let payments = data("payments");
    let skkm = data("skkm");
    let summary = &grades["summary"];
    let progress = &summary["progress"];
    let ipk = summary["ipk"].as_f64();
    let source = summary["source"]
        .as_str()
        .filter(|source| matches!(*source, "official" | "computed"));
    let ipk_status = tile_status("grades", ipk.is_some());
    let passes = summary["sks_passed"].as_i64();
    let found = krs["found"] == true && krs["totals"].is_object();
    let points = skkm["found"] == true;
    let valid_points = points
        .then(|| skkm["summary"]["valid_points"].as_f64())
        .flatten();
    let outstanding = outstanding_summary(
        &payments["outstanding_summary"],
        rows(&payments["outstanding_bills"]).len(),
    );
    json!({
        "ipk": {
            "value":ipk,"source":ipk.and(source),"predicate_estimate": ipk.and(summary["predicate_estimate"].as_str()),
            "status": if ipk_status == "unavailable" && (grades["found"] == false || summary["computed"]["course_count"] == 0) {"empty"} else {ipk_status},
        },
        "sks_passed":{
            "value":passes,"conversion_sks":passes.and(summary["conversion_sks"].as_i64()),
            "target_sks":passes.and(progress["target_sks"].as_i64()),"remaining_sks":passes.and(progress["remaining_sks"].as_i64()),
            "progress_percent":passes.and(progress["progress_percent"].as_f64()),"status":tile_status("grades",passes.is_some()),
        },
        "sks_current":{
            "value":found.then(|| krs["totals"]["sks"].as_i64().unwrap_or_default()),
            "courses":found.then(|| krs["totals"]["courses"].as_i64().unwrap_or_default()), "status":tile_status("krs",found),
        },
        "bills":{
            "status":if payments.is_null() {json!(status("payments"))} else {outstanding["status"].clone()},
            "has_outstanding":outstanding["has_outstanding"],"total_amount":outstanding["total_amount"], "total_amount_label":outstanding["total_amount_label"],
            "count":(outstanding["status"] != "unknown").then(|| outstanding["count"].clone()),
        },
        "skkm":{
            "valid_points":valid_points, "required_points":points.then(|| skkm["stats"]["required_points"].as_f64()).flatten(),
            "remaining_points":points.then(|| skkm["summary"]["remaining_points"].as_f64()).flatten(),
            "progress_percent":points.then(|| skkm["summary"]["progress_percent"].as_f64()).flatten(),
            "is_met": points.then(|| skkm["graduation_status"]["is_met"].as_bool()).flatten(),
            "status":tile_status("skkm",valid_points.is_some()),
        },
        "sources":sources,
        "pending_sources":names.into_iter().filter(|name| status(name) == "pending").collect::<Vec<_>>(),
        "syncing_sources":names.into_iter().filter(|name| status(name) == "syncing").collect::<Vec<_>>(),
    })
}

fn minutes(time: &Value) -> Option<u32> {
    let time = time.as_str()?;
    let hours = time.get(..2)?.parse::<u32>().ok()?;
    let minutes = time.get(3..5)?.parse::<u32>().ok()?;
    (time.get(2..3)? == ":").then_some(hours * 60 + minutes)
}

fn attach_attendance(summary: &mut Value, read: DatasetRead) {
    let shortcuts = read.data.unwrap_or_default();
    let joinable = shortcuts["classes"].is_array()
        && shortcuts["date"].is_string()
        && shortcuts["date"] == summary["date"];
    let status = read.meta["status"].as_str().unwrap_or("synced");
    let pending = if matches!(status, "failed" | "offline" | "missing") {
        "unavailable"
    } else {
        "checking"
    };
    let now = chrono::Utc::now() + chrono::TimeDelta::hours(7);
    let is_today = summary["date"].as_str() == Some(&now.date_naive().to_string());
    let classes = summary["today_classes"].as_array_mut().unwrap();
    for class in classes.iter_mut().filter(|class| class.is_object()) {
        let schedule = &class["schedule"];
        class["active_now"] = json!(
            is_today
                && minutes(&schedule["start_time"])
                    .zip(minutes(&schedule["end_time"]))
                    .is_some_and(
                        |(start, end)| (start..=end).contains(&(now.hour() * 60 + now.minute()))
                    )
        );
        let shortcut = joinable
            .then(|| {
                rows(&shortcuts["classes"]).iter().find(|shortcut| {
                    (!class["class_id"].is_null() && shortcut["class_id"] == class["class_id"])
                        || (!class["course_code"].is_null()
                            && shortcut["course_code"] == class["course_code"]
                            && shortcut["schedule"]["start_time"]
                                == class["schedule"]["start_time"])
                })
            })
            .flatten();
        if !joinable && class["attendance"].is_object() {
            if class["attendance"]["state"].is_null() {
                class["attendance"]["state"] = json!("ready");
            }
        } else {
            class["attendance"] =
                attendance_for(class, shortcut, if joinable { "ready" } else { pending });
        }
    }
    classes.sort_by_key(|class| {
        (
            Reverse(class["active_now"] == true),
            minutes(&class["schedule"]["start_time"]).unwrap_or(u32::MAX),
        )
    });
    let count = classes
        .iter()
        .filter(|class| class["attendance"]["actionable"] == true)
        .count();
    summary["actionable_attendance_count"] = json!(count);
    summary["attendance_sync"] = json!({"status":status,"synced_at":read.meta["synced_at"]});
}

fn attendance_for(class: &Value, shortcut: Option<&Value>, state: &str) -> Value {
    let present = shortcut.is_some();
    let shortcut = shortcut.unwrap_or(&Value::Null);
    let reliable = shortcut["attendance_target_reliable"] != false;
    let status = shortcut.get("attendance_status").cloned().unwrap_or_else(|| {
        let info = &shortcut["attendance_info"];
        let code = info["status"].as_str();
        let label = match code {
            Some("present") => Some("Hadir"),
            Some("late") => Some("Terlambat"),
            Some("permit") => Some("Izin"),
            Some("sick") => Some("Sakit"),
            Some("absent") => Some("Absen"),
            Some("open") => Some("Belum absen"),
            _ => None,
        };
        json!({"already_marked":matches!(code, Some("present"|"late"|"permit"|"sick")),"status":code,"label":label,"time":info["time"]})
    });
    let class_url = class["class_id"]
        .as_str()
        .zip(class["dosen_id"].as_str())
        .zip(class["course_id"].as_str())
        .map(|((id, dosen), course)| format!("/class/{id}?dosen_id={dosen}&course_id={course}"));
    let payload = shortcut.get("attendance_payload").cloned().or_else(|| {
        Some(json!({"courseid":shortcut["courses_id"].as_str()?,"modulesid":shortcut["meeting_id"].as_str()?,"pertemuan":shortcut["meeting_number"]}))
    });
    let meeting_number = shortcut["today_material"]
        .get("meeting_number")
        .filter(|value| !value.is_null())
        .unwrap_or(&shortcut["meeting_number"]);
    let meeting_url = shortcut["meeting_url"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            Some(format!(
                "/meeting/{}?courses_id={}",
                shortcut["meeting_id"].as_str()?,
                shortcut["assignment_payload"]["courses_id"].as_str()?
            ))
        });
    json!({
        "state":state,"available":present,"target_reliable":present && reliable,"class_url":class_url,
        "actionable":present && reliable && status["already_marked"] != true && status["window"] != "closed" && (payload.is_some() || class_url.is_some()),
        "meeting_id":shortcut["meeting_id"],"meeting_number":meeting_number,"today_material":shortcut["today_material"],"status":status,
        "payload":reliable.then_some(payload).flatten(),
        "context":(reliable && class_url.is_some()).then(|| json!({"class_id":class["class_id"],"dosen_id":class["dosen_id"],"course_id":class["course_id"]})),
        "meeting_url":meeting_url,
    })
}

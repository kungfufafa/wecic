use std::cmp::Reverse;
use std::collections::HashMap;

use chrono::{Datelike, NaiveDateTime, Timelike};
use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use super::common::{first, re, select, text, timestamp};
use super::{ExtractionError, ensure_not_login};

pub struct DashboardInputs<'a> {
    pub profile: &'a Value,
    pub sipandai_classes: &'a Value,
    pub student_course: &'a Value,
    pub credit_page: Option<&'a str>,
    pub credit_from_cache: bool,
    pub requested_fresh: bool,
    pub reference: NaiveDateTime,
}

pub fn extract(html: &str, inputs: DashboardInputs<'_>) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    let page = Html::parse_document(html);
    let root = page.root_element();
    let classes = entries(&inputs.sipandai_classes["classes"]);
    let mut overview = dashboard_overview(root);
    let class_credits = classes
        .iter()
        .map(|class| {
            digits(if class["credits"].is_null() {
                &class["course_info"]["credits"]
            } else {
                &class["credits"]
            })
        })
        .fold(0, u64::saturating_add);
    let overview_credits = digits(&overview["total_credits"]);
    let (total_credits, credit_cached) = if class_credits > 0 {
        (class_credits, false)
    } else if overview_credits > 0 {
        (overview_credits, false)
    } else {
        (
            inputs
                .credit_page
                .and_then(parse_credit_page_total)
                .unwrap_or_default(),
            inputs.credit_page.is_some() && inputs.credit_from_cache,
        )
    };
    overview["total_courses"] = json!(classes.len().to_string());
    overview["total_credits"] = json!(total_credits.to_string());
    let cached = credit_cached
        || [
            inputs.profile,
            inputs.sipandai_classes,
            inputs.student_course,
        ]
        .iter()
        .any(|payload| payload["_sync"]["data_origin"] == "server_cache");
    let now = timestamp();
    Ok(json!({
        "user_info": user_info(inputs.profile, inputs.sipandai_classes),
        "dashboard_overview": overview,
        "recent_activity": recent_activity(root),
        "classes_summary": classes_summary(classes, inputs.sipandai_classes, inputs.student_course, inputs.reference),
        "status": "success",
        "timestamp": now,
        "_sync": {
            "data_origin": if cached { "server_cache" } else { "upstream" },
            "requested_fresh": inputs.requested_fresh,
            "synced_at": now,
        },
    }))
}

pub fn parse(html: &str) -> Value {
    let page = Html::parse_document(html);
    let root = page.root_element();
    json!({
        "dashboard_overview": dashboard_overview(root),
        "recent_activity": recent_activity(root),
    })
}

fn dashboard_overview(root: ElementRef<'_>) -> Value {
    let mut courses = "0".to_owned();
    let mut credits = "0".to_owned();
    let first_text = |node, selector| first(node, selector).map_or_else(String::new, text);
    for node in select(root, "div.statistic-box, div.info-box, .card-statistic") {
        let title = first_text(node, "h3, .title, .stat-title").to_ascii_lowercase();
        let value = first_text(node, "h2, .value, .stat-value");
        if title.contains("mata kuliah") || title.contains("course") {
            courses = value;
        } else if title.contains("sks") || title.contains("credit") {
            credits = value;
        }
    }
    if courses == "0" {
        for table in select(root, "table") {
            for row in select(table, "tr") {
                if let [label, value, ..] = select(row, "td").as_slice() {
                    let label = text(*label).to_ascii_lowercase();
                    if label.contains("mata kuliah") {
                        courses = text(*value);
                    } else if label.contains("sks") {
                        credits = text(*value);
                    }
                }
            }
        }
    }
    json!({"total_courses": courses, "total_credits": credits, "gpa": null, "outstanding_payments": null})
}

fn recent_activity(root: ElementRef<'_>) -> Vec<Value> {
    select(root, ".activity-item, .announcement-item, .recent-item").into_iter().filter_map(|node| {
        let title = text(first(node, ".title, h4, .activity-title")?);
        if title.is_empty() || title == "0" {
            return None;
        }
        Some(json!({
            "title": title,
            "date": first(node, ".date, .time, .activity-date").map_or_else(String::new, text),
            "description": first(node, ".description, p, .activity-desc").map_or_else(String::new, text),
        }))
    }).collect()
}

pub fn parse_credit_page_total(html: &str) -> Option<u64> {
    let page = Html::parse_document(html);
    let root = page.root_element();
    let matches = re!(r"([0-9]{1,3})\s*sks");
    let is_term_total = |value| (12..=30).contains(&value);
    let mut best = None;
    for node in select(
        root,
        "tr, .card, .info-box, .statistic-box, .summary-item, .list-group-item",
    ) {
        let text = text(node).to_ascii_lowercase();
        for parts in matches.captures_iter(&text) {
            let value = parts[1].parse().expect("matched SKS value");
            let score = 1
                + 3 * i32::from(text.contains("total") || text.contains("jumlah"))
                + 2 * i32::from(
                    text.contains("ambil") || text.contains("krs") || text.contains("reg"),
                )
                + if is_term_total(value) {
                    2
                } else if value > 60 {
                    -3
                } else {
                    0
                };
            best = best.max(Some((score, value)));
        }
    }
    best.or_else(|| {
        matches
            .captures_iter(&text(root).to_ascii_lowercase())
            .map(|parts| {
                let value = parts[1].parse().expect("matched SKS value");
                (if is_term_total(value) { 2 } else { 1 }, value)
            })
            .max()
    })
    .map(|(_, value)| value)
}

fn scalar_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(true) => "1".into(),
        _ => String::new(),
    }
}

fn digits(value: &Value) -> u64 {
    let digits: String = scalar_string(value)
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        0
    } else {
        digits.parse::<i64>().unwrap_or(i64::MAX) as u64
    }
}

fn entries(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn user_info(profile: &Value, sipandai_classes: &Value) -> Value {
    let specific = &profile["personal_data"];
    let fallback = &sipandai_classes["student_info"];
    let mut info = Map::new();
    for (target, key) in [
        ("name", "nama"),
        ("nama", "nama"),
        ("student_id", "nim"),
        ("nim", "nim"),
        ("program_studi", "program_studi"),
    ] {
        let value = if specific[key].is_null() {
            &fallback[key]
        } else {
            &specific[key]
        };
        let truthy = match value {
            Value::Array(values) => !values.is_empty(),
            Value::Object(values) => !values.is_empty(),
            _ => !matches!(scalar_string(value).as_str(), "" | "0"),
        };
        if truthy {
            info.insert(target.into(), value.clone());
        }
    }
    if info.is_empty() {
        profile
            .get("user_info")
            .cloned()
            .filter(|value| !value.is_null())
            .unwrap_or(json!([]))
    } else {
        Value::Object(info)
    }
}

fn classes_summary(
    classes: &[Value],
    sipandai_classes: &Value,
    student_course: &Value,
    reference: NaiveDateTime,
) -> Value {
    let student_classes: HashMap<_, _> = entries(&student_course["classes"])
        .iter()
        .map(|class| (course_key(class), class))
        .collect();
    let day = [
        "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu",
    ][reference.weekday().num_days_from_monday() as usize];
    let current = reference.hour() * 60 + reference.minute();
    let mut today: Vec<_> = classes.iter().filter_map(|class| {
        let schedule = &class["schedule"];
        if normalize_day(&schedule["day"]) != day.to_ascii_lowercase() {
            return None;
        }
        let student = student_classes.get(&course_key(class)).copied().unwrap_or(&Value::Null);
        let params = &class["join_link"]["params"];
        let active = minutes(&schedule["start_time"]).zip(minutes(&schedule["end_time"]))
            .is_some_and(|(start, end)| (start..=end).contains(&current));
        let time = schedule.get("formatted_time").filter(|time| !time.is_null()).unwrap_or(&schedule["time_range"]);
        Some(json!({
            "class_id": params.get("id").filter(|value| !value.is_null()).map(scalar_string),
            "dosen_id": params.get("dosen_id").filter(|value| !value.is_null()).map(scalar_string),
            "course_id": params.get("course_id").filter(|value| !value.is_null()).map(scalar_string),
            "course_code": class["course_info"]["code"],
            "course_name": class["course_info"]["name"],
            "lecturer_name": class["lecturer_info"]["name"],
            "class_name": student["class_room_info"]["class_name"],
            "room": student["class_room_info"]["room"],
            "schedule": {
                "day": schedule["day"], "time": time,
                "start_time": schedule["start_time"], "end_time": schedule["end_time"],
            },
            "active_now": active,
        }))
    }).collect();
    today.sort_by_key(|class| {
        (
            Reverse(class["active_now"].as_bool().unwrap_or(false)),
            minutes(&class["schedule"]["start_time"]).unwrap_or(u32::MAX),
        )
    });
    let active_semester = sipandai_classes["semester_info"]
        .get("semester")
        .filter(|value| !value.is_null())
        .unwrap_or(&student_course["semester_info"]["semester"])
        .as_str()
        .map(str::trim)
        .filter(|semester| !semester.is_empty())
        .unwrap_or("N/A");
    json!({
        "total_classes": classes.len(),
        "active_semester": active_semester,
        "day": day,
        "date": reference.date().to_string(),
        "today_classes_count": today.len(),
        "actionable_attendance_count": 0,
        "today_classes": today,
    })
}

fn course_key(class: &Value) -> (String, String, String) {
    let schedule = &class["schedule"];
    let time = schedule["time_range"]
        .as_str()
        .map(str::trim)
        .filter(|time| !time.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let start = schedule["start_time"]
                .as_str()
                .filter(|time| !time.is_empty())?;
            let end = schedule["end_time"]
                .as_str()
                .filter(|time| !time.is_empty())?;
            Some(format!("{start}-{end}"))
        })
        .unwrap_or_else(|| scalar_string(&schedule["formatted_time"]).trim().to_owned());
    (
        scalar_string(&class["course_info"]["code"])
            .trim()
            .to_ascii_lowercase(),
        normalize_day(&schedule["day"]),
        time.to_ascii_lowercase(),
    )
}

fn normalize_day(value: &Value) -> String {
    let day = value
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match day.as_str() {
        "sunday" => "minggu",
        "monday" => "senin",
        "tuesday" => "selasa",
        "wednesday" => "rabu",
        "thursday" => "kamis",
        "friday" | "jum'at" => "jumat",
        "saturday" => "sabtu",
        _ => &day,
    }
    .to_owned()
}

fn minutes(value: &Value) -> Option<u32> {
    let time = re!(r"^([0-9]{2}):([0-9]{2})").captures(value.as_str()?)?;
    Some(time[1].parse::<u32>().ok()? * 60 + time[2].parse::<u32>().ok()?)
}

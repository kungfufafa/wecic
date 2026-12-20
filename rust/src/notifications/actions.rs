use std::collections::{BTreeMap, HashSet};

use laravel::time::{
    ZonedDateTime,
    civil::{Date, Time},
    tz::{Offset, TimeZone},
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    SnapshotStatus, Snapshots, Status, Urgency, date, metrics::bills, numeric, rows, string,
};

pub const SOURCES: [&str; 9] = [
    "krs",
    "advising",
    "payments",
    "skkm",
    "announcements",
    "portal_context",
    "grades",
    "assignments",
    "exams",
];
pub const QUEUED_SOURCES: [&str; 8] = [
    "krs",
    "advising",
    "payments",
    "skkm",
    "announcements",
    "portal_context",
    "grades",
    "exams",
];
const MAX_ITEMS: usize = 20;

#[derive(Debug, Serialize)]
pub struct ActionCenter {
    pub items: Vec<ActionItem>,
    pub counts: ActionCounts,
    pub meta: ActionMeta,
}

#[derive(Debug, Serialize)]
pub struct ActionCounts {
    pub total: usize,
    pub shown: usize,
    pub critical: usize,
    pub warning: usize,
    pub info: usize,
}

#[derive(Debug, Serialize)]
pub struct ActionMeta {
    pub pending_sources: Vec<&'static str>,
    pub syncing_sources: Vec<&'static str>,
    pub failed_sources: Vec<&'static str>,
    pub missing_sources: Vec<&'static str>,
    pub sources: BTreeMap<&'static str, ActionSource>,
    pub is_complete: bool,
    pub generated_at: String,
}

#[derive(Debug, Serialize)]
pub struct ActionSource {
    status: Status,
    pub synced_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ActionItem {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub title: String,
    pub description: Option<String>,
    #[serde(serialize_with = "serialize_date")]
    pub due_at: Option<Date>,
    pub days_left: Option<i64>,
    pub severity: Urgency,
    pub cta_label: &'static str,
    pub cta_url: String,
    pub cta_external: bool,
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<Value>,
}

fn serialize_date<S: serde::Serializer>(
    date: &Option<Date>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    date.map(|date| date.to_string()).serialize(serializer)
}

pub fn action_center(
    reads: &Snapshots,
    now: &ZonedDateTime,
    sandbox: bool,
    login_url: &str,
) -> ActionCenter {
    let now = now
        .timestamp()
        .to_zoned_datetime(TimeZone::fixed(Offset::constant(7)));
    let today = now.date();
    let get = |source: &str| {
        reads
            .get(source)
            .and_then(|snapshot| snapshot.data.as_ref())
            .unwrap_or(&Value::Null)
    };
    let sources: BTreeMap<_, _> = SOURCES
        .into_iter()
        .map(|source| {
            let read = reads.get(source);
            let present = !get(source).is_null();
            let status = match (present, read.map(|read| read.status)) {
                (_, Some(SnapshotStatus::Failed)) => Status::Failed,
                (false, Some(SnapshotStatus::Pending)) => Status::Pending,
                (false, _) => Status::Missing,
                (true, Some(SnapshotStatus::Syncing)) => Status::Syncing,
                (true, _) => Status::Ready,
            };
            (
                source,
                ActionSource {
                    status,
                    synced_at: read.and_then(|read| read.synced_at.clone()),
                },
            )
        })
        .collect();
    let with_status = |status| {
        SOURCES
            .into_iter()
            .filter(|source| sources[source].status == status)
            .collect::<Vec<_>>()
    };
    let pending_sources = with_status(Status::Pending);
    let syncing_sources = with_status(Status::Syncing);
    let failed_sources = with_status(Status::Failed);
    let missing_sources = with_status(Status::Missing);
    let is_complete = pending_sources.is_empty()
        && failed_sources.is_empty()
        && !missing_sources
            .iter()
            .any(|source| matches!(*source, "assignments" | "exams"));

    let announcements = get("announcements");
    let (krs, covered) = krs_item(get("krs"), get("advising"), announcements, today);
    let mut items = exams(get("exams"));
    items.extend(assignments(get("assignments"), &now));
    items.extend(krs);
    items.extend(payment(
        get("payments"),
        [&get("portal_context")["notice"], &announcements["notice"]],
        today,
    ));
    items.extend(questionnaire(get("portal_context"), login_url));
    items.extend(announcement_items(announcements, covered, today));
    items.extend(skkm(get("skkm"), get("grades")));
    items.extend(grades(get("grades")));
    let mut seen = HashSet::new();
    items.retain(|item| (!sandbox || !item.cta_external) && seen.insert(item.id.clone()));
    items.sort_by(|a, b| {
        (
            a.severity,
            a.due_at.is_none(),
            a.due_at,
            type_order(a.kind),
            &a.title,
        )
            .cmp(&(
                b.severity,
                b.due_at.is_none(),
                b.due_at,
                type_order(b.kind),
                &b.title,
            ))
    });
    let count = |severity| {
        items
            .iter()
            .filter(|item| item.severity == severity)
            .count()
    };
    let counts = ActionCounts {
        total: items.len(),
        shown: items.len().min(MAX_ITEMS),
        critical: count(Urgency::Critical),
        warning: count(Urgency::Warning),
        info: count(Urgency::Info),
    };
    items.truncate(MAX_ITEMS);
    ActionCenter {
        items,
        counts,
        meta: ActionMeta {
            pending_sources,
            syncing_sources,
            failed_sources,
            missing_sources,
            sources,
            is_complete,
            generated_at: format!("{:.6}", now.timestamp()),
        },
    }
}

fn type_order(kind: &str) -> u8 {
    match kind {
        "exam_upload" => 0,
        "assignment_due" => 1,
        "krs_validation" | "krs_submission" => 2,
        "bill_outstanding" | "payment_deadline" => 3,
        "questionnaire" => 4,
        "skkm_requirement" => 5,
        "announcement_deadline" => 6,
        "grade_alert" => 7,
        _ => 99,
    }
}

fn item(
    identity: (String, &'static str, &'static str),
    text: (String, String),
    deadline: Option<(Date, i64)>,
    severity: Urgency,
    link: (&'static str, String),
) -> ActionItem {
    ActionItem {
        id: identity.0,
        kind: identity.1,
        source: identity.2,
        title: text.0,
        description: Some(text.1),
        due_at: deadline.map(|deadline| deadline.0),
        days_left: deadline.map(|deadline| deadline.1),
        severity,
        cta_label: link.0,
        cta_url: link.1,
        cta_external: false,
        contact: None,
    }
}

fn days_left(today: Date, due: Date) -> i64 {
    due.duration_since(today).as_secs() / 86_400
}

fn suffix(days: i64) -> String {
    if days == 0 {
        " · hari terakhir".into()
    } else {
        format!(" · {days} hari lagi")
    }
}

fn long_date(date: Date) -> String {
    const DAYS: [&str; 7] = [
        "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu",
    ];
    format!(
        "{}, {}",
        DAYS[date.weekday().to_monday_zero_offset() as usize],
        short_date(date)
    )
}

pub(super) fn short_date(date: Date) -> String {
    const MONTHS: [&str; 12] = [
        "Januari",
        "Februari",
        "Maret",
        "April",
        "Mei",
        "Juni",
        "Juli",
        "Agustus",
        "September",
        "Oktober",
        "November",
        "Desember",
    ];
    format!(
        "{} {} {}",
        date.day(),
        MONTHS[(date.month() - 1) as usize],
        date.year()
    )
}

fn names_text(names: &[String]) -> String {
    let shown = &names[..names.len().min(3)];
    let mut text = match shown.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} dan {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => return String::new(),
    };
    if names.len() > shown.len() {
        text.push_str(&format!(" (+{} lainnya)", names.len() - shown.len()));
    }
    text
}

fn exams(data: &Value) -> Vec<ActionItem> {
    rows(&data["exams"])
        .filter_map(|exam| {
            let status = string(&exam["status"]).to_lowercase();
            let id = string(&exam["id"]);
            if exam["can_upload"].as_bool() != Some(true)
                || id.is_empty()
                || !id.bytes().all(|byte| byte.is_ascii_digit())
                || ["sudah", "terkirim", "uploaded", "selesai"]
                    .iter()
                    .any(|word| status.contains(word))
            {
                return None;
            }
            let course = exam["course_name"].as_str().unwrap_or_default().trim();
            let schedule = exam["schedule"].as_str().unwrap_or_default().trim();
            let title = if course.is_empty() {
                "Ujian sedang dibuka".into()
            } else {
                format!("Ujian {course} sedang dibuka")
            };
            let detail = if schedule.is_empty() {
                String::new()
            } else {
                format!(" ({schedule})")
            };
            Some(item(
                (format!("exam-{id}"), "exam_upload", "exams"),
                (
                    title,
                    format!("Upload jawaban sebelum sesi ditutup{detail}."),
                ),
                None,
                Urgency::Critical,
                ("Buka ujian", format!("/exam/{id}")),
            ))
        })
        .collect()
}

fn assignments(data: &Value, now: &ZonedDateTime) -> Vec<ActionItem> {
    rows(&data["assignments"])
        .filter_map(|assignment| {
            let due = date(&assignment["deadline_date"])?;
            let time = deadline_time(assignment["deadline"].as_str().unwrap_or_default());
            let deadline = due.at(time.hour(), time.minute(), time.second(), 0);
            let remaining = deadline.duration_since(now.datetime()).as_secs();
            if deadline <= now.datetime() || remaining > 48 * 3600 {
                return None;
            }
            let course = assignment["course_name"]
                .as_str()
                .unwrap_or_default()
                .trim();
            let material = assignment["material_title"]
                .as_str()
                .unwrap_or_default()
                .trim();
            let url = assignment["meeting_url"]
                .as_str()
                .filter(|url| url.starts_with("/meeting/"))
                .unwrap_or("/dashboard");
            let mut id = string(&assignment["meeting_id"]);
            if assignment["meeting_id"].is_null() {
                id = super::legacy_keys::md5(&format!("{course}|{material}"));
            }
            let title = if course.is_empty() {
                "Tugas belum dikumpulkan".into()
            } else {
                format!("Tugas {course}")
            };
            let material = if material.is_empty() {
                String::new()
            } else {
                format!("{material} · ")
            };
            let clock = if time == Time::constant(23, 59, 59, 0) {
                String::new()
            } else {
                format!(" pukul {:02}:{:02}", time.hour(), time.minute())
            };
            let description = format!("{material}Tenggat {}{clock}.", long_date(due));
            Some(item(
                (format!("assignment-{id}"), "assignment_due", "assignments"),
                (title, description),
                Some((due, days_left(now.date(), due))),
                if remaining <= 24 * 3600 {
                    Urgency::Critical
                } else {
                    Urgency::Warning
                },
                ("Kerjakan tugas", url.to_owned()),
            ))
        })
        .collect()
}

fn deadline_time(raw: &str) -> Time {
    let parts: Vec<_> = raw
        .split(|c: char| !c.is_ascii_digit() && c != ':' && c != '.')
        .filter(|part| !part.is_empty())
        .collect();
    for (index, part) in parts.iter().enumerate().skip(1) {
        let year = parts[index - 1];
        if year.len() != 4 || !year.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let mut fields = part.trim_end_matches('.').split([':', '.']);
        let (Some(hour), Some(minute)) = (fields.next(), fields.next()) else {
            continue;
        };
        let second = fields.next().unwrap_or("00");
        if hour.len() > 2 || minute.len() != 2 || second.len() != 2 {
            continue;
        }
        if let (Ok(hour), Ok(minute), Ok(second)) = (hour.parse(), minute.parse(), second.parse())
            && let Ok(time) = Time::new(hour, minute, second, 0)
        {
            return time;
        }
    }
    Time::constant(23, 59, 59, 0)
}

fn questionnaire(data: &Value, login_url: &str) -> Option<ActionItem> {
    let questionnaire = &data["questionnaire"];
    if questionnaire["available"].as_bool() != Some(true) {
        return None;
    }
    let year = questionnaire["academic_year"].as_str();
    let id = year.map_or_else(
        || "questionnaire-vmts".into(),
        |year| format!("questionnaire-vmts-{}", year.replace('/', "-")),
    );
    let title = year.map_or_else(
        || "Isi Kuesioner VMTS".into(),
        |year| format!("Isi Kuesioner VMTS T.A {year}"),
    );
    let mut item = item((id, "questionnaire", "portal_context"), (title,
        "Kuesioner wajib di awal tahun akademik. Pengisiannya ada di Portal Kampus, jadi kamu perlu login ulang di sana.".into()),
        None, Urgency::Warning, ("Buka di Portal Kampus", login_url.to_owned()));
    item.cta_external = true;
    Some(item)
}

fn announcement_items(data: &Value, covered: Option<(&str, Date)>, today: Date) -> Vec<ActionItem> {
    let mut candidates: BTreeMap<String, (Date, &Value)> = BTreeMap::new();
    for entry in rows(&data["upcoming_deadlines"]) {
        let id = string(&entry["announcement_id"]);
        let Some(due) = date(&entry["date"]) else {
            continue;
        };
        let days = days_left(today, due);
        if id.is_empty() || covered == Some((id.as_str(), due)) || !(0..=14).contains(&days) {
            continue;
        }
        if candidates
            .get(&id)
            .is_none_or(|(previous, _)| due < *previous)
        {
            candidates.insert(id, (due, entry));
        }
    }
    candidates
        .into_iter()
        .map(|(id, (due, entry))| {
            let label = long_date(due);
            let mut description = if entry["type"] == "period" {
                date(&entry["start"])
                    .filter(|start| *start > today)
                    .map_or_else(
                        || format!("Berlangsung sampai {label}."),
                        |start| format!("Mulai {} sampai {label}.", long_date(start)),
                    )
            } else {
                format!("Tenggat {label}.")
            };
            let context = entry["context"].as_str().unwrap_or_default().trim();
            if !context.is_empty() {
                description.push(' ');
                description.push_str(context);
            }
            if description.chars().count() > 200 {
                description = format!(
                    "{}...",
                    description.chars().take(200).collect::<String>().trim_end()
                );
            }
            let days = days_left(today, due);
            let severity = if days <= 2 {
                Urgency::Critical
            } else if days <= 7 {
                Urgency::Warning
            } else {
                Urgency::Info
            };
            item(
                (
                    format!("announcement-{id}"),
                    "announcement_deadline",
                    "announcements",
                ),
                (
                    entry["title"]
                        .as_str()
                        .unwrap_or("Pengumuman kampus")
                        .trim()
                        .to_owned(),
                    description,
                ),
                Some((due, days)),
                severity,
                ("Baca pengumuman", format!("/announcement/{id}")),
            )
        })
        .collect()
}

fn grades(data: &Value) -> Option<ActionItem> {
    let computed = &data["summary"]["computed"];
    let mut courses = Vec::new();
    for course in rows(&computed["d_courses"])
        .chain(rows(&computed["e_courses"]))
        .filter(|course| course.is_object())
    {
        let key = (
            string(&course["code"]).to_uppercase(),
            string(&course["name"]).to_lowercase(),
        );
        if let Some((_, existing)) = courses.iter_mut().find(|(entry, _)| *entry == key) {
            *existing = course;
        } else {
            courses.push((key, course));
        }
    }
    if courses.is_empty() {
        return None;
    }
    let names: Vec<_> = courses
        .iter()
        .filter_map(|(_, course)| {
            let name = course["name"].as_str().filter(|name| !name.is_empty())?;
            Some(
                course["letter"]
                    .as_str()
                    .map_or_else(|| name.to_owned(), |letter| format!("{name} ({letter})")),
            )
        })
        .collect();
    let hint = if names.is_empty() {
        String::new()
    } else {
        format!("Pertimbangkan mengulang {}. ", names_text(&names))
    };
    Some(item(
        ("grades-low".into(), "grade_alert", "grades"),
        (
            format!("{} MK bernilai D/E", courses.len()),
            format!("{hint}Cek jadwal Semester Pendek atau rencanakan di KRS berikutnya."),
        ),
        None,
        Urgency::Info,
        ("Lihat transkrip", "/transcript".into()),
    ))
}

fn skkm(data: &Value, grades: &Value) -> Option<ActionItem> {
    if data["found"].as_bool() != Some(true)
        || data["graduation_status"]["is_met"].as_bool() != Some(false)
    {
        return None;
    }
    let summary = &data["summary"];
    let valid = summary["valid_points"].as_f64();
    let required = data["stats"]["required_points"].as_f64();
    let mut description = match (valid, required) {
        (Some(valid), Some(required)) => format!(
            "Poin valid kamu {} dari {}.",
            format_number(valid),
            format_number(required)
        ),
        (Some(valid), None) => format!("Poin valid kamu {}.", format_number(valid)),
        _ => data["graduation_status"]["text"]
            .as_str()
            .unwrap_or("Status kelulusan SKKM belum memenuhi.")
            .to_owned(),
    };
    if let Some(pending) = summary["pending_points"]
        .as_f64()
        .filter(|points| *points > 0.0)
    {
        description.push_str(&format!(
            " {} poin masih menunggu validasi DPA.",
            format_number(pending)
        ));
    }
    let title = summary["remaining_points"]
        .as_f64()
        .filter(|points| *points > 0.0)
        .map_or_else(
            || "SKKM belum memenuhi syarat kelulusan".into(),
            |points| {
                format!(
                    "SKKM kurang {} poin untuk syarat lulus",
                    format_number(points)
                )
            },
        );
    let severity = if numeric(&grades["summary"]["progress"]["progress_percent"])
        .is_some_and(|progress| progress >= 75.0)
    {
        Urgency::Warning
    } else {
        Urgency::Info
    };
    Some(item(
        ("skkm-graduation".into(), "skkm_requirement", "skkm"),
        (title, description.trim().to_owned()),
        None,
        severity,
        ("Lihat SKKM", "/skkm".into()),
    ))
}

fn format_number(number: f64) -> String {
    let rounded = format!("{number:.2}");
    let (integer, fractional) = rounded.split_once('.').unwrap_or((&rounded, ""));
    let digits = integer.trim_start_matches('-');
    let mut out = if integer.starts_with('-') {
        "-".to_owned()
    } else {
        String::new()
    };
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            out.push('.');
        }
        out.push(digit);
    }
    let fractional = fractional.trim_end_matches('0');
    if !fractional.is_empty() {
        out.push(',');
        out.push_str(fractional);
    }
    out
}

fn krs_item<'a>(
    krs: &Value,
    advising: &Value,
    announcements: &'a Value,
    today: Date,
) -> (Option<ActionItem>, Option<(&'a str, Date)>) {
    let status = krs["status"]["code"].as_str().unwrap_or_default();
    if krs["found"].as_bool() != Some(true) || !matches!(status, "pending_dpa" | "not_submitted") {
        return (None, None);
    }
    let preferred = if status == "pending_dpa" {
        ["perwalian_perbaikan", "krs", "her_registrasi"]
    } else {
        ["her_registrasi", "krs", "perwalian_perbaikan"]
    };
    let mut periods = Vec::new();
    let mut add = |rank, start, end, announcement_id| {
        if let (Some(start), Some(end)) = (start, end)
            && start <= today
            && today <= end
        {
            periods.push((rank, end, start, announcement_id));
        }
    };
    for period in rows(&krs["periods"]) {
        let kind = period["kind"].as_str().unwrap_or("krs");
        if let Some(rank) = preferred.iter().position(|candidate| *candidate == kind) {
            add(rank, date(&period["start"]), date(&period["end"]), None);
        }
    }
    let rank = if status == "pending_dpa" { 2 } else { 0 };
    for announcement in rows(&announcements["items"]) {
        let title = string(&announcement["title"]).to_lowercase();
        if !title.match_indices("her").any(|(index, _)| {
            title[index + 3..]
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '-'))
                .starts_with("regis")
        }) {
            continue;
        }
        for deadline in
            rows(&announcement["deadlines"]).filter(|deadline| deadline["type"] == "period")
        {
            add(
                rank,
                date(&deadline["start"]),
                date(&deadline["date"]),
                announcement["id"].as_str(),
            );
        }
    }
    let mut seen = HashSet::new();
    let period = periods
        .into_iter()
        .filter(|(rank, end, start, _)| seen.insert((*rank, *start, *end)))
        .min_by_key(|(rank, end, start, _)| (*rank, *end, *start));
    if status == "not_submitted" && period.is_none() {
        return (None, None);
    }

    let contact = [&advising["dpa"], &krs["dpa"]].into_iter().find(|dpa| dpa.as_object().is_some_and(|fields| {
        fields.values().any(|value| value.as_str().is_some_and(|value| !value.trim().is_empty()))
    })).map(|dpa| {
        let field = |key: &str| dpa[key].as_str().map(str::trim).filter(|value| !value.is_empty());
        json!({"name":field("name"),"nidn":field("nidn"),"phone":field("phone"),"whatsapp":field("whatsapp"),"email":field("email")})
    });
    let deadline = period.map(|(_, due, _, _)| (due, days_left(today, due)));
    let urgency = if deadline.is_some_and(|(_, days)| days <= 3) {
        Urgency::Critical
    } else {
        Urgency::Warning
    };
    let ending = deadline.map(|(_, days)| suffix(days)).unwrap_or_default();
    let (id, kind, title, description) = if status == "pending_dpa" {
        let mut detail = contact
            .as_ref()
            .and_then(|contact| contact["name"].as_str())
            .map_or_else(
                || "Hubungi DPA kamu supaya KRS divalidasi".into(),
                |name| format!("Hubungi DPA {name} supaya KRS kamu divalidasi"),
            );
        if let Some((due, _)) = deadline {
            detail.push_str(&format!(" sebelum {}", long_date(due)));
        }
        detail.push_str(". Nilai semester ini baru bisa dilihat setelah KRS divalidasi.");
        (
            "krs-pending-dpa",
            "krs_validation",
            format!("KRS belum divalidasi DPA{ending}"),
            detail,
        )
    } else {
        let (rank, due, _, _) = period.expect("submission requires an open period");
        let label = match preferred[rank] {
            "her_registrasi" => "Her-registrasi & pengisian KRS",
            "perwalian_perbaikan" => "Perwalian & perbaikan KRS",
            _ => "Pengisian KRS",
        };
        (
            "krs-not-submitted",
            "krs_submission",
            format!("KRS belum diajukan{ending}"),
            format!(
                "{label} dibuka sampai {}. Isi KRS lalu minta validasi DPA.",
                long_date(due)
            ),
        )
    };
    let mut action = item(
        (id.into(), kind, "krs"),
        (title, description),
        deadline,
        urgency,
        ("Lihat KRS", "/krs".into()),
    );
    action.contact = contact;
    (
        Some(action),
        period.and_then(|(_, due, _, id)| Some((id?, due))),
    )
}

fn payment(data: &Value, notices: [&Value; 2], today: Date) -> Option<ActionItem> {
    if data.is_null() {
        return None;
    }
    let (paid, stage_one_due) = payment_stages(data);
    let deadline = notices
        .into_iter()
        .find_map(|notice| {
            let text = notice["text"].as_str()?.trim().to_lowercase();
            if text.is_empty()
                || (notice["kind"] != "payment"
                    && !["pembayaran", "bayar", "tagihan", "keuangan", "lunas"]
                        .iter()
                        .any(|word| text.contains(word))
                    && !text
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|word| word == "ukt"))
            {
                return None;
            }
            let due = rows(&notice["dates"]).filter_map(date).max()?;
            (due >= today).then(|| (due, days_left(today, due), stage_from_notice(&text)))
        })
        .filter(|(_, _, stage)| !stage.is_some_and(|stage| paid.contains(&stage)));
    let finance = bills(data);
    if finance["status"] == "outstanding" {
        let names: Vec<_> = rows(&data["outstanding_bills"])
            .filter_map(|bill| {
                bill["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            })
            .collect();
        let mut detail = if names.is_empty() {
            "Ada tagihan yang belum tercatat lunas di portal.".into()
        } else {
            format!("{}.", names_text(&names))
        };
        if let Some((due, _, _)) = deadline {
            detail.push_str(&format!(" Batas bayar {}.", long_date(due)));
        }
        if stage_one_due {
            detail.push_str(" Selama UKT tahap 1 belum lunas, PIN KRS belum bisa terbit.");
        }
        let title = finance["total_amount_label"].as_str().map_or_else(
            || "Ada tagihan belum lunas".into(),
            |label| format!("Tagihan belum lunas: {label}"),
        );
        let severity = if deadline.is_some_and(|(_, days, _)| days <= 7) {
            Urgency::Critical
        } else {
            Urgency::Warning
        };
        return Some(item(
            ("bills-outstanding".into(), "bill_outstanding", "payments"),
            (title, detail),
            deadline.map(|(due, days, _)| (due, days)),
            severity,
            ("Lihat tagihan", "/finance".into()),
        ));
    }
    let (due, days, stage) = deadline?;
    let title = stage.map_or_else(
        || "Batas pembayaran kuliah".into(),
        |stage| format!("Batas bayar UKT tahap {stage}"),
    ) + &suffix(days);
    let detail = format!(
        "Portal meminta pembayaran paling lambat {}. Kalau sudah membayar, status lunas baru muncul setelah Keuangan mencatatnya.",
        long_date(due)
    );
    let severity = if days <= 3 {
        Urgency::Critical
    } else if days <= 14 {
        Urgency::Warning
    } else {
        Urgency::Info
    };
    Some(item(
        (
            format!("payment-deadline-{due}"),
            "payment_deadline",
            "payments",
        ),
        (title, detail),
        Some((due, days)),
        severity,
        ("Cek status UKT", "/finance".into()),
    ))
}

fn stage_from_notice(text: &str) -> Option<i16> {
    text.match_indices("tahap").find_map(|(index, _)| {
        let rest = text[index + 5..].trim_start();
        let rest = rest.strip_prefix("ke").map_or(rest, |rest| {
            rest.trim_start_matches(|c: char| c.is_whitespace() || c == '-')
        });
        let digits: String = rest
            .chars()
            .take(2)
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

fn payment_stages(data: &Value) -> (HashSet<i16>, bool) {
    let history = &data["payment_history"];
    let bills = &data["outstanding_bills"];
    let bounded = |value: &Value, max| {
        value
            .as_i64()
            .or_else(|| {
                let text = value.as_str()?;
                text.bytes()
                    .all(|byte| byte.is_ascii_digit())
                    .then_some(text)?
                    .parse()
                    .ok()
            })
            .and_then(|value| i16::try_from(value).ok())
            .filter(|value| (1..=max).contains(value))
    };
    let year_of = |row: &Value| bounded(&row["study_year"], 10);
    let stage_of = |row: &Value| bounded(&row["installment_stage"], 12);
    let max_year = rows(history).chain(rows(bills)).filter_map(year_of).max();
    let mut votes = BTreeMap::new();
    let mut latest_vote = None;
    for row in rows(history) {
        let (Some(year), Some(stage), Some(paid)) =
            (year_of(row), stage_of(row), date(&row["paid_at"]))
        else {
            continue;
        };
        let month = 8 + (stage.min(4) - 1) * 3;
        let expected_year = [paid.year() - 1, paid.year()]
            .into_iter()
            .min_by_key(|candidate| {
                Date::new(candidate + month / 12, (month % 12 + 1) as i8, 1)
                    .map_or(u64::MAX, |expected| {
                        days_left(paid, expected).unsigned_abs()
                    })
            })
            .expect("candidate years are nonempty");
        let vote = expected_year - year + 1;
        *votes.entry(vote).or_insert(0) += 1;
        if latest_vote.is_none_or(|(latest, _)| paid > latest) {
            latest_vote = Some((paid, vote));
        }
    }
    let academic = data["student_info"]["academic_year"]
        .as_str()
        .and_then(|text| {
            let (first, next) = text.split_once('/')?;
            let first: i16 = first.trim().parse().ok()?;
            (i32::from(next.trim().parse::<i16>().ok()?) == i32::from(first) + 1).then_some(first)
        });
    let inferred = latest_vote
        .zip(academic)
        .and_then(|((_, latest), academic)| {
            let (&entry, _) = votes
                .iter()
                .max_by_key(|(year, count)| (**count, **year == latest, **year))?;
            let year = i32::from(academic) - i32::from(entry) + 1;
            ((1..=10).contains(&year) && max_year.is_none_or(|max| year >= i32::from(max)))
                .then_some(year as i16)
        });
    let Some(current) = inferred.or(max_year) else {
        return (HashSet::new(), false);
    };
    let billed: HashSet<_> = rows(bills)
        .filter(|row| year_of(row).unwrap_or(current) == current)
        .filter_map(stage_of)
        .collect();
    let mut entries = BTreeMap::<i16, (Option<i64>, i64)>::new();
    for row in rows(history).filter(|row| year_of(row) == Some(current)) {
        let Some(stage) = stage_of(row) else {
            continue;
        };
        let (paid, target) = entries.entry(stage).or_default();
        if let Some(amount) = row["amount"].as_i64() {
            *paid = Some(paid.unwrap_or_default().saturating_add(amount));
        }
        if let Some(amount) = row["installment_amount"].as_i64() {
            *target = (*target).max(amount);
        }
    }
    let paid: HashSet<_> = entries
        .into_iter()
        .filter_map(|(stage, (paid, target))| {
            (!billed.contains(&stage) || (target > 0 && paid.is_some_and(|paid| paid >= target)))
                .then_some(stage)
        })
        .collect();
    let stage_one_due = billed.contains(&1) && !paid.contains(&1);
    (paid, stage_one_due)
}

#[cfg(test)]
mod tests {
    use crate::notifications::Snapshot;

    use super::*;

    fn now() -> ZonedDateTime {
        "2026-04-14T10:00:00+07:00[+07:00]".parse().unwrap()
    }

    #[test]
    fn assignment_id_without_meeting_matches_php_md5() {
        let reads = Snapshots::from([(
            "assignments".into(),
            Snapshot {
                data: Some(json!({"assignments":[{
                    "course_name": " Basis Data ",
                    "material_title": "Normalisasi 🔬",
                    "deadline_date": "2026-04-14",
                    "deadline": "14 April 2026 12:30"
                }]})),
                ..Default::default()
            },
        )]);
        let actions = action_center(&reads, &now(), false, "https://portal.example.test");
        assert_eq!(
            actions.items[0].id,
            "assignment-0bc4a300498852ccedffd3ebc5898526"
        );
    }

    #[test]
    fn aggregates_orders_and_caps_actions_without_losing_counts() {
        let read = |data| Snapshot {
            data: Some(data),
            ..Default::default()
        };
        let examinations: Vec<_> = (1..=22)
            .map(|id| json!({"id":id,"can_upload":true,"course_name":format!("MK {id:02}")}))
            .collect();
        let reads = Snapshots::from([
            ("exams".into(), read(json!({"exams":examinations}))),
            (
                "assignments".into(),
                read(json!({"assignments":[
                    {"meeting_id":2,"course_name":"Rust","deadline_date":"2026-04-14","deadline":"14 April 2026 pukul 12.30","meeting_url":"/meeting/2?courses_id=8"},
                    {"meeting_id":3,"deadline_date":"2026-04-14","deadline":"14 April 2026 08:00"},
                    {"meeting_id":4,"deadline_date":"2026-04-16","deadline":"16 April 2026 10:01"}
                ]})),
            ),
            (
                "portal_context".into(),
                read(json!({"questionnaire":{"available":true,"academic_year":"2026/2027"}})),
            ),
        ]);
        let actions = action_center(&reads, &now(), false, "https://portal.example.test");
        assert_eq!(actions.counts.total, 24);
        assert_eq!(actions.counts.shown, 20);
        assert_eq!(actions.counts.critical, 23);
        assert_eq!(actions.items[0].id, "assignment-2");
        assert_eq!(actions.items[1].id, "exam-1");
        assert!(
            actions.items[0]
                .description
                .as_deref()
                .unwrap()
                .ends_with("pukul 12:30.")
        );
        assert!(actions.meta.is_complete);
        assert_eq!(
            action_center(&reads, &now(), true, "https://portal.example.test")
                .counts
                .total,
            23
        );
    }

    #[test]
    fn removes_announcements_covered_by_krs_and_paid_stage_notices() {
        let read = |data| Snapshot {
            data: Some(data),
            ..Default::default()
        };
        let reads = Snapshots::from([
            (
                "krs".into(),
                read(json!({"found":true,"status":{"code":"not_submitted"}})),
            ),
            (
                "announcements".into(),
                read(json!({
                    "items":[{"id":"a","title":"Her-registrasi","deadlines":[{"type":"period","start":"2026-04-13","date":"2026-04-15"}]}],
                    "upcoming_deadlines":[{"announcement_id":"a","date":"2026-04-15"},{"announcement_id":"b","date":"2026-04-19"},{"announcement_id":"b","date":"2026-04-18"}]
                })),
            ),
            (
                "portal_context".into(),
                read(
                    json!({"notice":{"kind":"payment","text":"Pembayaran tahap ke-2","dates":["2026-04-15"]}}),
                ),
            ),
            (
                "payments".into(),
                read(
                    json!({"payment_history":[{"study_year":1,"installment_stage":2,"paid_at":"2025-12-01"}]}),
                ),
            ),
            (
                "skkm".into(),
                read(
                    json!({"found":true,"graduation_status":{"is_met":false},"summary":{"remaining_points":4}}),
                ),
            ),
            (
                "grades".into(),
                read(
                    json!({"summary":{"progress":{"progress_percent":"80"},"computed":{"e_courses":[{"code":"X","name":"Rust","letter":"E"}]}}}),
                ),
            ),
            (
                "exams".into(),
                Snapshot {
                    status: SnapshotStatus::Failed,
                    ..Default::default()
                },
            ),
        ]);
        let actions = action_center(&reads, &now(), false, "");
        let ids: Vec<_> = actions.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "krs-not-submitted",
                "announcement-b",
                "skkm-graduation",
                "grades-low"
            ]
        );
        assert_eq!(actions.items[1].days_left, Some(4));
        assert_eq!(actions.meta.failed_sources, ["exams"]);
        assert!(!actions.meta.is_complete);
    }
}

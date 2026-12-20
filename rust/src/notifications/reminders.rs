use std::time::Duration;

use laravel::http::client::reqwest::Url;
use laravel::schedule::Schedule;
use laravel::time::{SignedDuration, Timestamp, ZonedDateTime, civil::Time, tz::TimeZone};
use serde_json::Value;

use crate::config::portal::PortalConfig;

use super::payload::{dedupe, internal_url};
use super::{ActionCenter, ActionItem, NotificationPayload, Snapshot, Urgency, rows, string};

pub fn schedule_away_reminders(schedule: &mut Schedule) {
    schedule
        .command("portal:remind-away")
        .every_ten_minutes()
        .without_overlapping_for(SignedDuration::from_secs(5 * 60));
}

#[derive(Debug, PartialEq, Eq)]
pub struct FollowUp {
    pub delay: Duration,
    pub lock_ttl: Duration,
    pub resync_after: Duration,
}

pub fn follow_up(config: &PortalConfig, now: &ZonedDateTime, classes: &[Value]) -> FollowUp {
    let options = &config.realtime.notifications;
    let mut delay = options.scan_interval.max(60);
    let elapsed = u64::from(now.hour() as u8) * 3600
        + u64::from(now.minute() as u8) * 60
        + u64::from(now.second() as u8);
    for class in classes {
        let Some(raw) = class["schedule"]["start_time"].as_str() else {
            continue;
        };
        let Some(colon) = raw.find(':').filter(|colon| (1..=2).contains(colon)) else {
            continue;
        };
        let Some((hour, minute)) = raw.get(..colon).zip(raw.get(colon + 1..colon + 3)) else {
            continue;
        };
        let (Ok(hour), Ok(minute)) = (hour.parse::<u64>(), minute.parse::<u64>()) else {
            continue;
        };
        if hour >= 24 || minute >= 60 {
            continue;
        }
        if let Some(until) = (hour * 3600 + minute * 60)
            .checked_sub(elapsed)
            .filter(|until| *until > 0)
        {
            delay = delay.min(until + 30);
        }
    }
    delay = delay.max(60);
    FollowUp {
        delay: Duration::from_secs(delay),
        lock_ttl: Duration::from_secs(delay.saturating_add(900)),
        resync_after: Duration::from_secs(options.follow_up_resync_after),
    }
}

pub struct AwayReminders<'a> {
    pub now: Timestamp,
    pub has_push_devices: bool,
    pub online_last_active: Option<Timestamp>,
    pub actions: &'a ActionCenter,
    pub dashboard: Option<&'a Snapshot>,
}

impl AwayReminders<'_> {
    pub fn evaluate(&self, config: &PortalConfig) -> Vec<NotificationPayload> {
        let age = |time: Timestamp| self.now.duration_since(time);
        let seconds =
            |value: u64| SignedDuration::from_secs(i64::try_from(value).unwrap_or(i64::MAX));
        if !config.mobile.away_reminders
            || !self.has_push_devices
            || self
                .online_last_active
                .is_some_and(|time| age(time) < seconds(config.session_refresh_interval))
        {
            return Vec::new();
        }
        let recent = |value: Option<&str>| {
            value
                .and_then(|time| time.parse::<Timestamp>().ok())
                .is_some_and(|time| age(time) <= seconds(config.mobile.away_reminder_max_data_age))
        };
        let mut reminders: Vec<_> = self
            .actions
            .items
            .iter()
            .filter(|item| {
                recent(
                    self.actions
                        .meta
                        .sources
                        .get(item.source)
                        .and_then(|source| source.synced_at.as_deref()),
                )
            })
            .filter_map(deadline)
            .collect();

        if let Some(dashboard) = self.dashboard
            && recent(dashboard.synced_at.as_deref())
            && let Some(data) = &dashboard.data
        {
            let now = self
                .now
                .to_zoned_datetime(TimeZone::fixed(laravel::time::tz::Offset::constant(7)));
            let date = now.date().to_string();
            let summary = &data["classes_summary"];
            if summary["date"].as_str() == Some(&date) {
                let minute = i16::from(now.hour()) * 60 + i16::from(now.minute());
                let mut classes: Vec<_> = rows(&summary["today_classes"])
                    .filter_map(|class| {
                        let schedule = &class["schedule"];
                        let start = clock_minute(&schedule["start_time"])?;
                        let end = clock_minute(&schedule["end_time"])?;
                        (start <= minute && minute <= end).then_some((start, class))
                    })
                    .collect();
                classes.sort_by_key(|(start, _)| *start);
                reminders.extend(
                    classes
                        .into_iter()
                        .map(|(_, class)| class_started(class, &date)),
                );
            }
        }
        reminders
    }
}

fn clock_minute(value: &Value) -> Option<i16> {
    let time: Time = value.as_str()?.get(..5)?.parse().ok()?;
    Some(i16::from(time.hour()) * 60 + i16::from(time.minute()))
}

pub fn deadline_reminders(items: &[ActionItem]) -> Vec<NotificationPayload> {
    items.iter().filter_map(deadline).collect()
}

fn deadline(item: &ActionItem) -> Option<NotificationPayload> {
    let date = item.due_at?.to_string();
    let severity = match item.severity {
        Urgency::Critical => "critical",
        Urgency::Warning => "warning",
        Urgency::Info => return None,
    };
    Some(NotificationPayload {
        kind: "deadline_reminder".into(),
        dataset: Some(item.source.to_owned()),
        record_key: Some(item.id.chars().take(255).collect()),
        dedupe_key: dedupe(&["reminder", &item.id, &date, severity]),
        title: item.title.chars().take(255).collect(),
        body: item.description.clone(),
        url: Some(openable_url(if item.cta_external {
            ""
        } else {
            &item.cta_url
        })),
        urgency: item.severity,
    })
}

pub fn attendance_reminders(classes: &[Value]) -> Vec<NotificationPayload> {
    classes
        .iter()
        .filter_map(|class| {
            let meeting = string(&class["meeting_id"]);
            let attendance = &class["attendance_payload"];
            if meeting.is_empty()
                || attendance
                    .as_object()
                    .is_none_or(|payload| payload.is_empty())
                || class["active_now"].as_bool() != Some(true)
                || class["attendance_status"]["already_marked"].as_bool() == Some(true)
            {
                return None;
            }
            let course = class["course_name"].as_str().unwrap_or_default().trim();
            let course_id = string(&attendance["courseid"]);
            let url = format!(
                "/meeting/{}?courses_id={}",
                encode_path(&meeting),
                encode_path(&course_id)
            );
            Some(NotificationPayload {
                kind: "attendance_open".into(),
                dataset: None,
                record_key: Some(meeting.chars().take(255).collect()),
                dedupe_key: dedupe(&["attendance", &meeting]),
                title: if course.is_empty() {
                    "Absen kelas yang sedang berlangsung".into()
                } else {
                    format!("Absen {course} sekarang")
                }
                .chars()
                .take(255)
                .collect(),
                body: Some(
                    "Kelas sedang berlangsung dan absensimu belum tercatat. Kirim dari WeCIC."
                        .into(),
                ),
                url: Some(openable_url(&url)),
                urgency: Urgency::Warning,
            })
        })
        .collect()
}

fn class_started(class: &Value, date: &str) -> NotificationPayload {
    let course = class["course_name"].as_str().unwrap_or_default().trim();
    let room = class["room"].as_str().unwrap_or_default().trim();
    let key = [
        string(&class["class_id"]),
        string(&class["course_id"]),
        course.to_owned(),
        string(&class["schedule"]["start_time"]),
    ]
    .join("|");
    let room = if room.is_empty() {
        String::new()
    } else {
        format!("Ruang {room}. ")
    };
    NotificationPayload {
        kind: "class_started".into(),
        dataset: None,
        record_key: Some(format!("{date}|{key}").chars().take(255).collect()),
        dedupe_key: dedupe(&["class_started", date, &key]),
        title: if course.is_empty() {
            "Kelasmu sudah dimulai".into()
        } else {
            format!("Kelas {course} sudah dimulai")
        }
        .chars()
        .take(255)
        .collect(),
        body: Some(format!("{room}Buka WeCIC untuk cek dan kirim absensimu.")),
        url: Some("/dashboard".into()),
        urgency: Urgency::Info,
    }
}

fn openable_url(path: &str) -> String {
    if let Some(path) = internal_url(path)
        && (!path.starts_with("/meeting/")
            || Url::parse(&format!("https://example.invalid{path}"))
                .ok()
                .is_some_and(|url| {
                    url.query_pairs()
                        .any(|(name, value)| name == "courses_id" && !value.trim().is_empty())
                }))
    {
        return path;
    }
    "/dashboard".into()
}

pub(super) fn encode_path(value: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            write!(result, "%{byte:02X}").expect("writing to String succeeds");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;
    use serde_json::json;

    use super::*;
    use crate::notifications::{Snapshots, action_center};

    #[test]
    fn away_uses_fresh_sources_recalculates_class_time_and_skips_active_students() {
        let now: Timestamp = "2026-11-01T01:30:00Z".parse().unwrap();
        let summary = |date| {
            json!({"classes_summary":{"date":date,"today_classes":[
                {"class_id":12,"course_name":"Rust","active_now":false,"room":"1","schedule":{"start_time":"08:00","end_time":"08:30"}},
                {"class_id":13,"course_name":"PHP","active_now":true,"schedule":{"start_time":"08:31","end_time":"09:30"}}
            ]}})
        };
        let config = PortalConfig::from_env(&Env::default());
        let source = |data| Snapshot {
            data: Some(data),
            synced_at: Some(now.to_string()),
            ..Default::default()
        };
        let reads = Snapshots::from([
            (
                "announcements".into(),
                source(
                    json!({"upcoming_deadlines":[{"announcement_id":"1","date":"2026-11-02","title":"Deadline"}]}),
                ),
            ),
            (
                "assignments".into(),
                Snapshot {
                    data: Some(
                        json!({"assignments":[{"meeting_id":1,"deadline_date":"2026-11-01"}]}),
                    ),
                    synced_at: Some("2026-10-28T00:00:00Z".into()),
                    ..Default::default()
                },
            ),
        ]);
        let actions = action_center(
            &reads,
            &now.to_zoned_datetime(TimeZone::UTC),
            false,
            &config.login_url,
        );
        let dashboard = source(summary("2026-11-01"));
        let mut evaluator = AwayReminders {
            now,
            has_push_devices: true,
            online_last_active: None,
            actions: &actions,
            dashboard: Some(&dashboard),
        };
        let reminders = evaluator.evaluate(&config);
        assert_eq!(
            reminders
                .iter()
                .map(|reminder| reminder.kind.as_str())
                .collect::<Vec<_>>(),
            ["deadline_reminder", "class_started"]
        );
        assert_eq!(reminders[1].title, "Kelas Rust sudah dimulai");
        assert!(
            deadline_reminders(&actions.items)
                .iter()
                .any(|item| item == &reminders[0])
        );
        let yesterday = source(summary("2026-10-31"));
        evaluator.dashboard = Some(&yesterday);
        assert_eq!(evaluator.evaluate(&config), reminders[..1]);
        evaluator.online_last_active = Some(now);
        assert!(evaluator.evaluate(&config).is_empty());
        evaluator.online_last_active = None;
        evaluator.has_push_devices = false;
        assert!(evaluator.evaluate(&config).is_empty());
    }

    #[test]
    fn attendance_links_are_encoded_and_missing_course_links_fall_back() {
        let reminders = attendance_reminders(&[
            json!({"meeting_id":"A /","attendance_payload":{"courseid":"C+"},"active_now":true}),
            json!({"meeting_id":12,"attendance_payload":{"other":true},"active_now":true}),
            json!({"meeting_id":13,"attendance_payload":{"courseid":4},"active_now":true,"attendance_status":{"already_marked":true}}),
        ]);
        assert_eq!(reminders.len(), 2);
        assert_eq!(
            reminders[0].url.as_deref(),
            Some("/meeting/A%20%2F?courses_id=C%2B")
        );
        assert_eq!(reminders[1].url.as_deref(), Some("/dashboard"));
        assert_eq!(openable_url("//example.com"), "/dashboard");
        assert_eq!(openable_url("/meeting/42?courses_id=%20"), "/dashboard");
    }

    #[test]
    fn follow_up_prefers_the_next_class_and_honors_the_minimum_delay() {
        let config = PortalConfig::from_env(&Env::default());
        let now: ZonedDateTime = "2026-11-01T08:00:00+07:00[+07:00]".parse().unwrap();
        assert_eq!(
            follow_up(&config, &now, &[]).delay,
            Duration::from_secs(600)
        );
        let plan = follow_up(
            &config,
            &now,
            &[
                json!({"schedule":{"start_time":"7:59"}}),
                json!({"schedule":{"start_time":"8:03"}}),
            ],
        );
        assert_eq!(plan.delay, Duration::from_secs(210));
        assert_eq!(plan.lock_ttl, Duration::from_secs(1110));
        let now: ZonedDateTime = "2026-11-01T08:00:55+07:00[+07:00]".parse().unwrap();
        assert_eq!(
            follow_up(&config, &now, &[json!({"schedule":{"start_time":"8:01"}})]).delay,
            Duration::from_secs(60)
        );
    }
}

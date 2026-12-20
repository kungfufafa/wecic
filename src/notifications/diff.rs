use std::collections::{BTreeMap, HashSet};

use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::portal::PortalConfig;

use super::payload::{dedupe, internal_url};
use super::reminders::encode_path;
use super::{NotificationPayload, Urgency, date, numeric, rows, string};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Baseline(BTreeMap<String, BTreeMap<String, Entry>>);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry(Value, String);

pub struct NotificationHistory<'a> {
    pub payload: &'a NotificationPayload,
    pub created_at: Timestamp,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rekey {
    pub dataset: String,
    pub kind: String,
    pub old_key: String,
    pub new_key: String,
    pub url: Option<String>,
}

pub struct SnapshotChanges {
    pub notifications: Vec<NotificationPayload>,
    pub rekeys: Vec<Rekey>,
    pub baseline: Baseline,
}

pub fn snapshot_changes(
    config: &PortalConfig,
    dataset: &str,
    data: &Value,
    previous: &Baseline,
    history: &[NotificationHistory<'_>],
    now: Timestamp,
) -> SnapshotChanges {
    let mut result = SnapshotChanges {
        notifications: Vec::new(),
        rekeys: Vec::new(),
        baseline: Baseline::default(),
    };
    let Some(dataset_config) = config.datasets.get(dataset) else {
        return result;
    };
    for rule in &dataset_config.notify {
        let (Some(kind), Some(template)) = (rule["type"].as_str(), rule["title"].as_str()) else {
            continue;
        };
        let added = match rule["on"].as_str() {
            Some("added") => true,
            Some("changed") if rule["field"].is_string() => false,
            _ => continue,
        };
        let old = previous.0.get(kind);
        let records_path = rule["records"].as_str();
        let Some(records) = records(records_path, data).filter(|_| passes(&rule["requires"], data))
        else {
            if let Some(old) = old {
                result.baseline.0.insert(kind.to_owned(), old.clone());
            }
            continue;
        };
        let url = |record: &Value| {
            rule["url"].as_str().and_then(|template| {
                internal_url(&render(template, record, &Value::Null, &Value::Null, true))
            })
        };
        let urgency = match rule["urgency"].as_str() {
            Some("critical") => Urgency::Critical,
            Some("warning") => Urgency::Warning,
            _ => Urgency::Info,
        };
        let mut changes = Vec::new();
        let mut next = BTreeMap::new();
        let mut aliases_to_add = Vec::new();
        for record in records {
            if !passes(&rule["when"], &record) {
                continue;
            }
            let key = if records_path.is_none() {
                "_".into()
            } else if let Some(key) =
                record_key(rows(&rule["key"]).filter_map(Value::as_str), &record)
            {
                key
            } else {
                continue;
            };
            let new = if added {
                Value::Bool(true)
            } else {
                normalize(get(&record, string(&rule["field"]).as_str()))
            };
            if new.is_null()
                || (!rule["ignore"].is_null() && matches(&rule["ignore"], &new))
                || next.contains_key(&key)
            {
                continue;
            }
            let mut aliases = Vec::new();
            if rule.get("aliases").is_some() {
                aliases.extend(rows(&rule["aliases"]).filter_map(|paths| {
                    record_key(rows(paths).filter_map(Value::as_str), &record)
                }));
            } else if let Some(alias) = record_key(["legacy_id"].into_iter(), &record) {
                aliases.push(alias);
            }
            let prior = old.and_then(|old| {
                std::iter::once(&key)
                    .chain(&aliases)
                    .find_map(|key| old.get(key).map(|entry| (key, entry)))
            });
            let old_value = prior.map_or(&Value::Null, |(_, entry)| &entry.0);
            let prior_time = prior.map_or("", |(_, entry)| entry.1.as_str());
            if let Some((old_key, _)) = prior.filter(|(old_key, _)| *old_key != &key) {
                result.rekeys.push(Rekey {
                    dataset: dataset.to_owned(),
                    kind: kind.to_owned(),
                    old_key: old_key.clone(),
                    new_key: key.clone(),
                    url: url(&record),
                });
            }
            if old.is_some()
                && (if added {
                    prior.is_none()
                } else {
                    *old_value != new
                        && matches(&rule["from"], old_value)
                        && matches(&rule["to"], &new)
                })
            {
                let identity = if added {
                    dedupe(&[dataset, kind, &key, "added"])
                } else {
                    dedupe(&[
                        dataset,
                        kind,
                        &key,
                        &php_json(old_value),
                        prior_time,
                        &php_json(&new),
                    ])
                };
                let title = render(template, &record, old_value, &new, false);
                let body = rule["body"]
                    .as_str()
                    .map(|template| render(template, &record, old_value, &new, false))
                    .filter(|body| !body.is_empty());
                changes.push(NotificationPayload {
                    kind: kind.to_owned(),
                    dataset: Some(dataset.to_owned()),
                    record_key: Some(key.chars().take(255).collect()),
                    dedupe_key: identity,
                    title: if title.is_empty() {
                        "Ada pembaruan di portal".into()
                    } else {
                        title.chars().take(255).collect()
                    },
                    body,
                    url: url(&record),
                    urgency,
                });
            }
            let first_seen = if *old_value == new {
                prior_time.to_owned()
            } else {
                utc_iso(now)
            };
            for alias in aliases {
                aliases_to_add.push((alias, key.clone()));
            }
            next.insert(key, Entry(new, first_seen));
        }
        for (alias, key) in aliases_to_add {
            let entry = next[&key].clone();
            next.entry(alias).or_insert(entry);
        }
        if let Some(old) = old {
            let room = config
                .notifications
                .max_baseline_records
                .saturating_sub(next.len());
            let mut retained: Vec<_> = old
                .iter()
                .filter(|(key, _)| !next.contains_key(*key))
                .collect();
            retained.sort_by(|(_, a), (_, b)| b.1.cmp(&a.1));
            next.extend(
                retained
                    .into_iter()
                    .take(room)
                    .map(|(key, entry)| (key.clone(), entry.clone())),
            );
        }
        result.baseline.0.insert(kind.to_owned(), next);

        let repeat_days = rule["repeat_window_days"].as_i64().unwrap_or_default();
        if added && repeat_days > 0 {
            let mut seen: HashSet<_> = history
                .iter()
                .filter(|previous| {
                    previous.payload.kind == kind
                        && now.duration_since(previous.created_at).as_secs()
                            <= repeat_days.saturating_mul(86400)
                })
                .map(|previous| reads_as(previous.payload))
                .collect();
            changes.retain(|change| seen.insert(reads_as(change)));
        }
        let max = rule["max_per_sync"]
            .as_i64()
            .and_then(|max| usize::try_from(max.max(0)).ok())
            .unwrap_or(config.notifications.max_per_sync);
        if changes.len() > max {
            let overflow = changes.split_off(max);
            if let Some(title) = rule["overflow"]["title"].as_str() {
                let identity: Vec<_> = [dataset, kind, "overflow"]
                    .into_iter()
                    .chain(overflow.iter().map(|item| item.dedupe_key.as_str()))
                    .collect();
                let body = overflow
                    .iter()
                    .map(|item| item.title.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let body = if body.chars().count() > 500 {
                    format!(
                        "{}...",
                        body.chars().take(500).collect::<String>().trim_end()
                    )
                } else {
                    body
                };
                changes.push(NotificationPayload {
                    kind: kind.to_owned(),
                    dataset: Some(dataset.to_owned()),
                    record_key: None,
                    dedupe_key: dedupe(&identity),
                    title: title
                        .replace(":count", &overflow.len().to_string())
                        .chars()
                        .take(255)
                        .collect(),
                    body: Some(body),
                    url: rule["overflow"]["url"].as_str().and_then(internal_url),
                    urgency,
                });
            }
        }
        result.notifications.extend(changes);
    }
    result
}

fn utc_iso(now: Timestamp) -> String {
    format!("{now:.6}")
}

fn records(path: Option<&str>, data: &Value) -> Option<Vec<Value>> {
    let Some(path) = path else {
        return (data.is_object() || data.is_array()).then(|| vec![data.clone()]);
    };
    if let Some((parent_path, child_path)) = path.split_once(".*.") {
        let parents = array_members(get(data, parent_path))?;
        return Some(
            parents
                .into_iter()
                .flat_map(|parent| {
                    let children = array_members(get(parent, child_path)).unwrap_or_default();
                    let mut context = parent.clone();
                    let (container, key) = child_path.rsplit_once('.').unwrap_or(("", child_path));
                    let nested = if container.is_empty() {
                        Some(&mut context)
                    } else {
                        container
                            .split('.')
                            .try_fold(&mut context, |value, key| value.get_mut(key))
                    };
                    if let Some(object) = nested.and_then(Value::as_object_mut) {
                        object.remove(key);
                    }
                    children.into_iter().filter_map(move |child| {
                        let mut child = child.as_object()?.clone();
                        child.insert("parent".into(), context.clone());
                        Some(Value::Object(child))
                    })
                })
                .collect(),
        );
    }
    Some(
        array_members(get(data, path))?
            .into_iter()
            .filter(|row| row.is_object() || row.is_array())
            .cloned()
            .collect(),
    )
}

fn array_members(value: &Value) -> Option<Vec<&Value>> {
    if let Some(array) = value.as_array() {
        return Some(array.iter().collect());
    }
    value.as_object().map(|object| object.values().collect())
}

fn get<'a>(data: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(data, |data, key| {
        if data.is_array() {
            key.parse::<usize>()
                .ok()
                .and_then(|index| data.get(index))
                .unwrap_or(&Value::Null)
        } else {
            &data[key]
        }
    })
}

fn record_key<'a>(paths: impl Iterator<Item = &'a str>, record: &Value) -> Option<String> {
    let parts: Vec<_> = paths
        .map(|path| match normalize(get(record, path)) {
            Value::Bool(true) => "1".into(),
            value => string(&value),
        })
        .collect();
    if parts.iter().all(String::is_empty) {
        return None;
    }
    let key = parts.join("|");
    Some(if key.chars().count() > 191 {
        format!("sha1:{}", super::legacy_keys::sha1(&key))
    } else {
        key
    })
}

fn normalize(value: &Value) -> Value {
    match value {
        Value::String(value) if value.trim().is_empty() => Value::Null,
        Value::String(value) => value.trim().into(),
        Value::Array(values) if values.is_empty() => Value::Null,
        Value::Object(values) if values.is_empty() => Value::Null,
        Value::Array(_) | Value::Object(_) => php_json(value).into(),
        value => value.clone(),
    }
}

fn php_json(value: &Value) -> String {
    let mut result = String::new();
    let compact = if value.is_f64() && value.as_f64().is_some_and(|value| value.fract() == 0.0) {
        format!("{:.0}", value.as_f64().expect("known number"))
    } else {
        value.to_string()
    };
    for c in compact.chars() {
        if c == '/' {
            result.push_str("\\/");
        } else if c.is_ascii() {
            result.push(c);
        } else {
            use std::fmt::Write;
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(result, "\\u{unit:04x}").expect("writing to String succeeds");
            }
        }
    }
    result
}

fn passes(guards: &Value, data: &Value) -> bool {
    guards.as_object().is_none_or(|guards| {
        guards
            .iter()
            .all(|(path, matcher)| matches(matcher, &normalize(get(data, path))))
    })
}

fn matches(matcher: &Value, value: &Value) -> bool {
    match matcher {
        Value::Null => true,
        Value::Array(candidates) => candidates.iter().any(|candidate| matches(candidate, value)),
        Value::Bool(_) => matcher == value,
        Value::Number(_) => numeric(value) == matcher.as_f64(),
        Value::String(matcher) => match matcher.as_str() {
            "@any" => true,
            "@empty" => value.is_null(),
            "@filled" => !value.is_null(),
            "@true" => value.as_bool() == Some(true),
            "@false" => value.as_bool() == Some(false),
            "@positive" => numeric(value).is_some_and(|number| number > 0.0),
            "@zero" => numeric(value) == Some(0.0),
            _ => {
                (value.is_string() || value.is_number())
                    && string(value).to_lowercase() == matcher.to_lowercase()
            }
        },
        Value::Object(_) => false,
    }
}

fn render(template: &str, record: &Value, old: &Value, new: &Value, url: bool) -> String {
    let mut output = String::new();
    let mut remaining = template;
    while let Some((prefix, candidate)) = remaining.split_once(':') {
        output.push_str(prefix);
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut field = &candidate[..candidate.find(|c| !allowed(c)).unwrap_or(candidate.len())];
        if !field.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            output.push(':');
            remaining = candidate;
            continue;
        }
        while let Some(path) = candidate[field.len()..].strip_prefix('.') {
            let end = path.find(|c| !allowed(c)).unwrap_or(path.len());
            if end == 0 {
                break;
            }
            field = &candidate[..field.len() + 1 + end];
        }
        remaining = &candidate[field.len()..];
        let modifier = ["|date", "|path"]
            .into_iter()
            .find(|suffix| remaining.starts_with(suffix));
        if let Some(modifier) = modifier {
            remaining = &remaining[modifier.len()..];
        }
        let value = match (url, field) {
            (false, "old") => old,
            (false, "new") => new,
            _ => get(record, field),
        };
        let text = match value {
            Value::Bool(true) => "ya".to_owned(),
            Value::Bool(false) => "tidak".to_owned(),
            _ => string(value).trim().to_owned(),
        };
        if url {
            if modifier == Some("|path") {
                if let Some(path) = internal_url(&text) {
                    output.push_str(&path);
                }
            } else {
                output.push_str(&encode_path(&text));
            }
        } else if modifier == Some("|date") {
            if let Some(date) = date(value) {
                output.push_str(&super::actions::short_date(date));
            } else {
                output.push_str(&text);
            }
        } else {
            output.push_str(&text);
        }
    }
    output.push_str(remaining);
    if url {
        return output;
    }
    output
        .replace("()", "")
        .replace("( )", "")
        .split(" · ")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches([' ', ',', ':', ';'])
        .to_owned()
}

fn reads_as(payload: &NotificationPayload) -> String {
    format!(
        "{} {}",
        payload.title,
        payload.body.as_deref().unwrap_or_default()
    )
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;
    use serde_json::json;

    use super::*;

    #[test]
    fn record_key_matches_php_sha1_after_191_characters() {
        let long = "é".repeat(190);
        assert_eq!(
            record_key(
                ["name", "suffix"].into_iter(),
                &json!({"name": long, "suffix": "ab"})
            )
            .as_deref(),
            Some("sha1:97a531a6817ebebc46362c8c4dba8e81c241e9d1"),
        );
        assert_eq!(
            record_key(["name", "suffix"].into_iter(), &json!({"name": long})).unwrap(),
            format!("{long}|"),
        );
    }

    #[test]
    fn unreadable_snapshots_keep_baselines_and_aliases_do_not_resend() {
        let config = PortalConfig::from_env(&Env::default());
        let at = "2026-11-01T00:00:00Z".parse().unwrap();
        let mut baseline = Baseline::default();
        let mut check = |data| {
            let changes = snapshot_changes(&config, "announcements", &data, &baseline, &[], at);
            baseline = changes.baseline;
            (changes.notifications, changes.rekeys)
        };
        assert!(
            check(json!({"items":[{"id":"old","title":"Schedule"}]}))
                .0
                .is_empty()
        );
        assert!(check(json!({})).0.is_empty());
        let (notifications, rekeys) = check(json!({"items":[
            {"id":"renamed","legacy_id":"old","title":"Schedule"},
            {"id":"new","title":"Room change"},
            {"id":"duplicate","duplicate_of":"new","title":"Room change"}
        ]}));
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].title, "Pengumuman: Room change");
        assert_eq!(rekeys[0].old_key, "old");
        assert_eq!(rekeys[0].url.as_deref(), Some("/announcement/renamed"));
    }

    #[test]
    fn nested_grade_rules_generate_overflow_and_stable_dedupe_keys() {
        let mut config = PortalConfig::from_env(&Env::default());
        config.notifications.max_per_sync = 1;
        let at = "2026-11-01T00:00:00Z".parse().unwrap();
        let dataset = |letter| {
            json!({"found":true,"semesters":[{"label":"2026/2027","courses":[
                {"code":"a","name":"Algorithms","sks":3,"letter":letter},
                {"code":"b","name":"Data","sks":2,"letter":letter}
            ]}]})
        };
        let first = snapshot_changes(
            &config,
            "grades",
            &dataset(""),
            &Baseline::default(),
            &[],
            at,
        );
        let changed = snapshot_changes(&config, "grades", &dataset("A"), &first.baseline, &[], at);
        assert_eq!(changed.notifications.len(), 2);
        assert_eq!(
            changed.notifications[0].body.as_deref(),
            Some("2026/2027 · 3 SKS")
        );
        assert_eq!(changed.notifications[1].title, "1 nilai lain juga keluar");
        assert_eq!(changed.notifications[1].record_key, None);
        assert!(
            snapshot_changes(&config, "grades", &dataset("A"), &changed.baseline, &[], at)
                .notifications
                .is_empty()
        );
    }
}

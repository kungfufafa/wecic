use std::collections::{BTreeSet, HashMap, VecDeque};

use serde::Serialize;
use serde_json::Value;

use crate::config::portal::PortalConfig;

use super::{entries, scalar};

pub(crate) fn at<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.')
        .filter(|part| !part.is_empty())
        .fold(value, |value, part| match value {
            Value::Array(_) => part
                .parse::<usize>()
                .ok()
                .and_then(|index| value.get(index))
                .unwrap_or(&Value::Null),
            value => &value[part],
        })
}

pub(crate) fn record_key(record: &Value, parent: &Value, fields: &[Value]) -> Option<String> {
    let parts: Vec<_> = fields
        .iter()
        .filter_map(Value::as_str)
        .map(|path| {
            let value = if let Some(path) = path.strip_prefix("parent.") {
                at(parent, path)
            } else {
                at(record, path)
            };
            scalar(value).unwrap_or_default().trim().to_owned()
        })
        .collect();
    parts
        .iter()
        .any(|part| !part.is_empty())
        .then(|| parts.join("|"))
}

pub(crate) fn canonical(value: &Value, volatile: &[String]) -> Value {
    match value {
        Value::Object(fields) => {
            let mut fields: serde_json::Map<_, _> = fields
                .iter()
                .filter(|(key, _)| !volatile.contains(key))
                .map(|(key, value)| (key.clone(), canonical(value, volatile)))
                .collect();
            fields.sort_keys();
            if fields.is_empty() {
                Value::Array(Vec::new())
            } else {
                Value::Object(fields)
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|value| canonical(value, volatile))
                .collect(),
        ),
        _ => value.clone(),
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ArchiveChange {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ArchiveDiff {
    pub changes: Vec<ArchiveChange>,
    pub total: usize,
    pub truncated: bool,
}

pub fn compare(
    config: &PortalConfig,
    dataset: Option<&str>,
    old: &Value,
    new: &Value,
    limit: Option<usize>,
) -> ArchiveDiff {
    let mut keys = HashMap::new();
    if let Some(config) = dataset.and_then(|name| config.datasets.get(name)) {
        let guards = config
            .archive
            .as_ref()
            .map(|archive| entries(&archive["guards"]))
            .unwrap_or_default();
        for rule in guards.iter().chain(&config.notify) {
            let Some(path) = rule["records"].as_str() else {
                continue;
            };
            let fields = entries(&rule["key"]);
            if !fields.is_empty() {
                keys.entry(path.to_owned())
                    .or_insert_with(|| fields.to_vec());
            }
            if let Some((path, _)) = path.split_once(".*.") {
                let parent: Vec<_> = fields
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|field| field.strip_prefix("parent."))
                    .map(|field| Value::String(field.to_owned()))
                    .collect();
                if !parent.is_empty() {
                    keys.entry(path.to_owned()).or_insert(parent);
                }
            }
        }
    }
    let mut diff = Diff {
        keys,
        volatile: &config.archive.volatile_keys,
        changes: Vec::new(),
        total: 0,
        limit: limit.unwrap_or(usize::MAX),
    };
    diff.walk(old, new, "", "", (&Value::Null, &Value::Null));
    ArchiveDiff {
        truncated: diff.total > diff.changes.len(),
        total: diff.total,
        changes: diff.changes,
    }
}

struct Diff<'a> {
    keys: HashMap<String, Vec<Value>>,
    volatile: &'a [String],
    changes: Vec<ArchiveChange>,
    total: usize,
    limit: usize,
}

impl Diff<'_> {
    fn walk(
        &mut self,
        old: &Value,
        new: &Value,
        path: &str,
        rule_path: &str,
        parents: (&Value, &Value),
    ) {
        if old == new {
            return;
        }
        match (old, new) {
            (Value::Object(old_fields), Value::Object(new_fields)) => {
                let fields: BTreeSet<_> = old_fields.keys().chain(new_fields.keys()).collect();
                for field in fields
                    .into_iter()
                    .filter(|key| !self.volatile.contains(key))
                {
                    self.walk(
                        &old[field],
                        &new[field],
                        &child(path, field),
                        &child(rule_path, field),
                        parents,
                    );
                }
            }
            (Value::Array(old_items), Value::Array(new_items)) => {
                let keys = self
                    .keys
                    .get(rule_path)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let identity = |item, parent| {
                    record_key(item, parent, keys)
                        .map(|key| format!("key:{key}"))
                        .unwrap_or_else(|| format!("value:{}", canonical(item, self.volatile)))
                };
                let mut available: HashMap<_, VecDeque<_>> = HashMap::new();
                for (index, item) in new_items.iter().enumerate() {
                    available
                        .entry(identity(item, parents.1))
                        .or_default()
                        .push_back(index);
                }
                let mut matches: Vec<_> = old_items
                    .iter()
                    .map(|item| {
                        available
                            .get_mut(&identity(item, parents.0))
                            .and_then(VecDeque::pop_front)
                    })
                    .collect();
                let mut used: Vec<_> = (0..new_items.len())
                    .map(|index| matches.contains(&Some(index)))
                    .collect();
                if keys.is_empty() {
                    for (index, matched) in matches.iter_mut().enumerate() {
                        if matched.is_none()
                            && let Some(next) = used.get_mut(index)
                            && !*next
                            && old_items[index].is_object() == new_items[index].is_object()
                        {
                            *matched = Some(index);
                            *next = true;
                        }
                    }
                }
                let child_rule = child(rule_path, "*");
                for (index, matched) in matches.into_iter().enumerate() {
                    if let Some(new_index) = matched {
                        self.walk(
                            &old_items[index],
                            &new_items[new_index],
                            &format!("{path}[{index}]"),
                            &child_rule,
                            (&old_items[index], &new_items[new_index]),
                        );
                    } else {
                        self.leaves(&old_items[index], &format!("{path}[{index}]"), false);
                    }
                }
                for (index, added) in used.into_iter().enumerate() {
                    if !added {
                        self.leaves(&new_items[index], &format!("{path}[+{index}]"), true);
                    }
                }
            }
            (_, Value::Null) => self.leaves(old, path, false),
            (Value::Null, _) => self.leaves(new, path, true),
            _ => self.change(path, Some(render(old)), Some(render(new))),
        }
    }

    fn leaves(&mut self, value: &Value, path: &str, added: bool) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                for (key, value) in fields {
                    if !self.volatile.contains(key) {
                        self.leaves(value, &child(path, key), added);
                    }
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (i, value) in items.iter().enumerate() {
                    self.leaves(value, &format!("{path}[{i}]"), added);
                }
            }
            Value::Null => {}
            _ => {
                let text = render(value);
                if added {
                    self.change(path, None, Some(text));
                } else {
                    self.change(path, Some(text), None);
                }
            }
        }
    }

    fn change(&mut self, path: &str, before: Option<String>, after: Option<String>) {
        if before == after {
            return;
        }
        self.total += 1;
        if self.changes.len() < self.limit {
            self.changes.push(ArchiveChange {
                path: path.to_owned(),
                before,
                after,
            });
        }
    }
}

fn render(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn child(path: &str, field: &str) -> String {
    if path.is_empty() {
        field.to_owned()
    } else {
        format!("{path}.{field}")
    }
}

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
                let old_tokens: Vec<_> = old_items
                    .iter()
                    .map(|item| identity(item, parents.0))
                    .collect();
                let new_tokens: Vec<_> = new_items
                    .iter()
                    .map(|item| identity(item, parents.1))
                    .collect();
                let (matches, used) = align(
                    old_items,
                    new_items,
                    &old_tokens,
                    &new_tokens,
                    self.volatile,
                );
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

const MAX_ALIGNMENT_CELLS: usize = 40_000;

fn align(
    old: &[Value],
    new: &[Value],
    old_tokens: &[String],
    new_tokens: &[String],
    volatile: &[String],
) -> (Vec<Option<usize>>, Vec<bool>) {
    let keyed = |token: &str| token.starts_with("key:");
    let mut available: HashMap<_, VecDeque<_>> = HashMap::new();
    for (index, token) in new_tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| keyed(token))
    {
        available.entry(token).or_default().push_back(index);
    }
    let mut used = vec![false; new.len()];
    let mut matches: Vec<_> = old_tokens
        .iter()
        .map(|token| {
            let index = available.get_mut(token)?.pop_front()?;
            used[index] = true;
            Some(index)
        })
        .collect();
    let old_rest: Vec<_> = (0..old.len()).filter(|&i| matches[i].is_none()).collect();
    let new_rest: Vec<_> = (0..new.len()).filter(|&i| !used[i]).collect();
    let old_keys: Vec<_> = old_rest.iter().map(|&i| old_tokens[i].as_str()).collect();
    let new_keys: Vec<_> = new_rest.iter().map(|&i| new_tokens[i].as_str()).collect();

    let mut next = (0, 0);
    for (a, b) in common_subsequence(&old_keys, &new_keys)
        .into_iter()
        .chain([(old_rest.len(), new_rest.len())])
    {
        let left = &old_rest[next.0..a];
        let right = &new_rest[next.1..b];
        let both_keyed = |i: usize, j: usize| keyed(&old_tokens[i]) && keyed(&new_tokens[j]);
        let scalars = left
            .iter()
            .map(|&i| &old[i])
            .chain(right.iter().map(|&i| &new[i]))
            .all(|value| !value.is_object() && !value.is_array());
        let positional = (left.len() == 1 && right.len() == 1 && !both_keyed(left[0], right[0]))
            || (scalars && left.len() == right.len())
            || left.len().saturating_mul(right.len()) > MAX_ALIGNMENT_CELLS;
        if positional {
            for (&i, &j) in left.iter().zip(right) {
                matches[i] = Some(j);
                used[j] = true;
            }
        } else {
            let mut remaining = right;
            for &i in left {
                if let Some(offset) = remaining.iter().position(|&j| {
                    old_tokens[i] == new_tokens[j]
                        || (!both_keyed(i, j) && same_record(&old[i], &new[j], volatile))
                }) {
                    let j = remaining[offset];
                    matches[i] = Some(j);
                    used[j] = true;
                    remaining = &remaining[offset + 1..];
                }
            }
        }
        if a < old_rest.len() {
            matches[old_rest[a]] = Some(new_rest[b]);
            used[new_rest[b]] = true;
        }
        next = (a + 1, b + 1);
    }
    (matches, used)
}

fn common_subsequence(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let (rows, columns) = (old_end - prefix, new_end - prefix);
    let mut matches: Vec<_> = (0..prefix).map(|i| (i, i)).collect();
    if rows > 0 && columns > 0 && rows.saturating_mul(columns) <= MAX_ALIGNMENT_CELLS {
        let mut lengths = vec![vec![0; columns + 1]; rows + 1];
        for i in (0..rows).rev() {
            for j in (0..columns).rev() {
                lengths[i][j] = if old[prefix + i] == new[prefix + j] {
                    1 + lengths[i + 1][j + 1]
                } else {
                    lengths[i + 1][j].max(lengths[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < rows && j < columns {
            if old[prefix + i] == new[prefix + j] {
                matches.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if lengths[i + 1][j] >= lengths[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    matches.extend((0..suffix).map(|i| (old_end + i, new_end + i)));
    matches
}

fn same_record(old: &Value, new: &Value, volatile: &[String]) -> bool {
    fn fields(value: &Value, volatile: &[String]) -> Option<HashMap<String, String>> {
        let fields: Vec<_> = match value {
            Value::Object(fields) => fields
                .iter()
                .filter(|(key, _)| !volatile.contains(key))
                .map(|(key, val)| (key.clone(), val))
                .collect(),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, val)| (i.to_string(), val))
                .collect(),
            _ => return None,
        };
        Some(
            fields
                .into_iter()
                .filter(|(_, val)| !val.is_null() && !val.is_array() && !val.is_object())
                .map(|(key, val)| (key, render(val).trim().to_owned()))
                .filter(|(_, val)| !val.is_empty())
                .collect(),
        )
    }
    let (Some(old), Some(new)) = (fields(old, volatile), fields(new, volatile)) else {
        return false;
    };
    let shared = old
        .iter()
        .filter(|(key, val)| new.get(*key) == Some(*val))
        .count();
    let overlap = old.keys().filter(|key| new.contains_key(*key)).count();
    shared * 2 >= old.len() + new.len() - overlap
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

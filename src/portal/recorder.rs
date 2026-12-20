use super::url_guard::RFC3986_ENCODE_SET;
use super::{PortalConnection, PortalSession, PortalSessionManager};
use crate::config::portal::PortalConfig;
use crate::snapshots::{DatasetKey, OfflineAccess, SnapshotStore};
use jiff::Timestamp;
use percent_encoding::utf8_percent_encode;
use regex::{Captures, Regex, RegexBuilder};
use scraper::{ElementRef, Html, Node, Selector};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9_-]+").unwrap());
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9.-]+\.[a-z]{2,}").unwrap()
});
static PHONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\+?(?:62|0)8[0-9]{2}(?:[ .-]?[0-9]){6,10}\b").unwrap());
static TOKEN_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)csrf|xsrf|token|session.?id|phpsessid|password|kata.?sandi").unwrap()
});
static TOKEN_PARAMETER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b([\w-]*(?:csrf|xsrf|token|session.?id|phpsessid|password)[\w-]*)=[^&\s"'<>#]+"#,
    )
    .unwrap()
});
static LECTURER_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:nama\s+)?dosen(?:\s+(?:pengampu\w*|pembimbing(?:\s+\w+)?|wali))?$").unwrap()
});
const PROFILE_IDENTITY_KEYS: &[&str] = &[
    "nama",
    "nim",
    "email",
    "hp",
    "telp",
    "alamat_rumah",
    "tempat_lahir",
    "tanggal_lahir",
    "nisn",
    "asal_sekolah",
    "alamat_sekolah",
];

#[derive(Clone, Default)]
pub struct RecordingContext {
    pub names: Vec<String>,
    pub student_ids: Vec<String>,
    pub emails: Vec<String>,
    pub user_info: BTreeMap<String, String>,
    pub uploaded_file_names: Vec<String>,
    pub secrets: Vec<String>,
    pub lecturers: Vec<String>,
}

impl RecordingContext {
    pub async fn from_session(
        token: &str,
        session: &PortalSession,
        connection: &PortalConnection,
        sessions: PortalSessionManager,
    ) -> Self {
        let mut context = Self {
            student_ids: vec![session.username.clone()],
            secrets: connection.cookies.values(),
            ..Self::default()
        };
        context.secrets.push(token.to_owned());
        for (key, value) in &session.user_info {
            context.add_identity(key, key, value);
        }
        let config = connection.config.as_ref();
        let offline = OfflineAccess::new(
            config.clone(),
            sessions,
            laravel::config().app.key.as_deref(),
        );
        let owner = offline.owner_for_username(&session.username);
        let store = SnapshotStore::new(config.sync.snapshot_retention);
        if let Ok(Some(profile)) = store
            .get(&owner, &DatasetKey::unparameterized("profile"))
            .await
        {
            let profile = &profile.data;
            context.add_profile_identity(profile.get("profile").unwrap_or(profile), "profile");
        }
        for dataset in ["lms_classes", "classes"] {
            if let Ok(Some(classes)) = store
                .get(&owner, &DatasetKey::unparameterized(dataset))
                .await
            {
                collect_lecturers(&classes.data, &mut context.lecturers);
            }
        }
        context
    }

    fn add_identity(&mut self, key: &str, path: &str, value: &str) {
        match key {
            "name" | "nama" | "student_name" | "nama_mahasiswa" => {
                self.names.push(value.to_owned())
            }
            "student_id" | "nim" | "npm" | "username" | "nomor_induk" => {
                self.student_ids.push(value.to_owned())
            }
            _ if EMAIL.is_match(value) => self.emails.push(value.to_owned()),
            _ => {
                self.user_info.insert(path.to_owned(), value.to_owned());
            }
        }
    }

    fn add_profile_identity(&mut self, data: &Value, path: &str) {
        walk_cache_values(data, &mut |key, value, parents| {
            let key = key.to_ascii_lowercase();
            if PROFILE_IDENTITY_KEYS.contains(&key.as_str()) {
                let numeric;
                let value = match value {
                    Value::String(value) => value.trim(),
                    Value::Number(number) => {
                        numeric = number.to_string();
                        &numeric
                    }
                    _ => return,
                };
                if value.chars().count() >= 3 && value.chars().any(char::is_alphanumeric) {
                    let field = std::iter::once(path)
                        .chain(parents.iter().copied())
                        .chain([key.as_str()])
                        .collect::<Vec<_>>()
                        .join("_");
                    self.add_identity(&key, &field, value);
                }
            }
        });
    }

    fn has_identity(&self) -> bool {
        self.names
            .iter()
            .any(|name| name.trim().chars().count() >= 3 && name.chars().any(char::is_alphabetic))
            && self
                .student_ids
                .iter()
                .any(|id| id.trim().chars().count() >= 3)
    }
}

fn collect_lecturers(data: &Value, names: &mut Vec<String>) {
    walk_cache_values(data, &mut |key, value, _| {
        let lecturer = match key {
            "lecturer_name" => value.as_str(),
            "lecturer_info" => value.get("name").and_then(Value::as_str),
            _ => None,
        };
        if let Some(name) = lecturer.map(str::trim).filter(|name| !name.is_empty())
            && !names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            names.push(name.to_owned());
        }
    });
}

fn walk_cache_values(data: &Value, visit: &mut impl FnMut(&str, &Value, &[&str])) {
    fn walk<'a>(
        data: &'a Value,
        parents: &mut Vec<&'a str>,
        visit: &mut impl FnMut(&str, &Value, &[&str]),
    ) {
        match data {
            Value::Object(fields) => {
                for (key, value) in fields {
                    visit(key, value, parents);
                    parents.push(key);
                    walk(value, parents, visit);
                    parents.pop();
                }
            }
            Value::Array(items) => {
                for value in items {
                    walk(value, parents, visit);
                }
            }
            _ => {}
        }
    }
    walk(data, &mut Vec::new(), visit);
}

pub struct PortalResponseRecorder {
    enabled: bool,
    root: PathBuf,
}

impl PortalResponseRecorder {
    pub fn new(config: &PortalConfig, production: bool) -> Self {
        Self {
            enabled: config.debug.record_action_responses
                && (!production || config.debug.allow_in_production),
            root: PathBuf::from(&config.debug.capture_path),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn record(&self, action: &str, html: &str, context: &RecordingContext) -> Option<PathBuf> {
        if !self.enabled {
            return None;
        }
        let sanitized = Self::sanitize(html, context)?;
        let action = ACTION
            .replace_all(&action.to_ascii_lowercase(), "_")
            .into_owned();
        let action = action.trim_matches(['-', '_']);
        let directory = self
            .root
            .join(if action.is_empty() { "unknown" } else { action });
        let stamp = Timestamp::now().strftime("%Y-%m-%d_%H%M%S");
        let hash = hex::encode(&Sha256::digest(sanitized.as_bytes())[..4]);
        let file = directory.join(format!("{stamp}_{hash}.html"));
        write_capture(&directory, &file, sanitized.as_bytes()).ok()?;
        Some(file)
    }

    pub fn sanitize(html: &str, context: &RecordingContext) -> Option<String> {
        if html.trim().is_empty() || !context.has_identity() {
            return None;
        }
        let mut document = Html::parse_document(html);
        let mut redactor = Redactor::new(context, &document)?;
        let remove = Selector::parse(
            "script, style, iframe, object, embed, template, svg, math, meta[http-equiv]",
        )
        .unwrap();
        let inactive = document
            .select(&remove)
            .map(|element| element.id())
            .collect::<Vec<_>>();
        for id in inactive {
            document.tree.get_mut(id)?.detach();
        }
        for node in document.tree.values_mut() {
            match node {
                Node::Text(text) => text.text = redactor.redact(text).into(),
                Node::Comment(comment) => comment.comment = String::new().into(),
                Node::Element(element) => {
                    let hidden = element.name() == "input"
                        && element
                            .attr("type")
                            .is_some_and(|kind| kind.eq_ignore_ascii_case("hidden"));
                    let password = element.name() == "input"
                        && element
                            .attr("type")
                            .is_some_and(|kind| kind.eq_ignore_ascii_case("password"));
                    let token_field = [
                        element.attr("name"),
                        element.attr("id"),
                        element.attr("property"),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| TOKEN_NAME.is_match(value));
                    for (name, value) in &mut element.attrs {
                        let name = name.local.as_ref();
                        let token_value = matches!(name, "value" | "content")
                            && (password || token_field || (hidden && looks_like_token(value)));
                        *value = if token_value
                            || (name != "name" && name != "id" && TOKEN_NAME.is_match(name))
                        {
                            "SANITIZED_TOKEN".into()
                        } else if name == "data-cfemail"
                            || value.contains("/cdn-cgi/l/email-protection")
                        {
                            "mahasiswa@example.test".into()
                        } else if name.starts_with("on")
                            || matches!(name, "srcdoc" | "srcset" | "style")
                            || value
                                .trim_start()
                                .to_ascii_lowercase()
                                .starts_with("javascript:")
                        {
                            String::new().into()
                        } else {
                            redactor.redact(value).into()
                        };
                    }
                }
                _ => {}
            }
        }
        Some(document.html())
    }
}

struct Redactor {
    rules: Vec<(Regex, String)>,
    emails: HashMap<String, String>,
    phones: HashMap<String, String>,
    next_email: usize,
}

impl Redactor {
    fn new(context: &RecordingContext, document: &Html) -> Option<Self> {
        let mut entries = BTreeMap::new();
        let mut add = |value: &str, report: &str, split: bool, secret: bool| {
            let value = value.trim();
            if value.is_empty() {
                return;
            }
            let strings = if split {
                std::iter::once(value)
                    .chain(
                        value
                            .split_whitespace()
                            .filter(|word| word.chars().count() >= 3),
                    )
                    .collect::<Vec<_>>()
            } else {
                vec![value]
            };
            for value in strings {
                let encoded = utf8_percent_encode(value, RFC3986_ENCODE_SET).to_string();
                for encoded in [
                    value.to_owned(),
                    encoded.clone(),
                    encoded.replace("%20", "+"),
                ] {
                    entries
                        .entry(encoded)
                        .or_insert((report.to_owned(), secret));
                }
            }
        };
        for secret in &context.secrets {
            add(secret, "SANITIZED_COOKIE", false, true);
        }
        for name in &context.names {
            add(name, "MAHASISWA UJI", true, false);
        }
        for id in &context.student_ids {
            add(id, "20990000001", false, false);
        }
        for (key, value) in &context.user_info {
            let field = ACTION
                .replace_all(&key.to_ascii_lowercase(), "_")
                .to_ascii_uppercase();
            add(value, &format!("DATA_MAHASISWA_{field}"), false, false);
        }
        for (index, name) in context.uploaded_file_names.iter().enumerate() {
            let base = if index == 0 {
                "berkas-unggahan".to_owned()
            } else {
                format!("berkas-unggahan-{}", index + 1)
            };
            let ext = Path::new(name).extension().and_then(|ext| ext.to_str());
            let placeholder = ext.map_or_else(|| base.clone(), |ext| format!("{base}.{ext}"));
            add(name, &placeholder, false, true);
        }
        for (index, name) in lecturer_names(context, document).iter().enumerate() {
            add(
                name,
                &format!("Dosen Uji {}", letters(index + 1)),
                true,
                false,
            );
        }
        let mut entries = entries.into_iter().collect::<Vec<_>>();
        entries.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
        let rules = entries
            .into_iter()
            .map(|(value, (placeholder, secret))| {
                let escaped = regex::escape(&value);
                let pattern = if secret || value.contains('%') || value.contains('+') {
                    escaped
                } else {
                    format!(r"\b{escaped}\b")
                };
                Some((
                    RegexBuilder::new(&pattern)
                        .case_insensitive(true)
                        .build()
                        .ok()?,
                    placeholder,
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            rules,
            emails: context
                .emails
                .iter()
                .map(|email| {
                    (
                        email.to_ascii_lowercase(),
                        "mahasiswa@example.test".to_owned(),
                    )
                })
                .collect(),
            phones: HashMap::new(),
            next_email: 1,
        })
    }

    fn redact(&mut self, value: &str) -> String {
        let value = TOKEN_PARAMETER.replace_all(value, "${1}=SANITIZED_TOKEN");
        let mut sanitized = String::with_capacity(value.len());
        let mut offset = 0;
        for matched in EMAIL.find_iter(&value) {
            sanitized.push_str(&self.redact_identity(&value[offset..matched.start()]));
            let email = matched.as_str().to_ascii_lowercase();
            if email.ends_with("@example.test") {
                sanitized.push_str(matched.as_str());
            } else {
                let placeholder = self.emails.entry(email).or_insert_with(|| {
                    let placeholder = format!("surel{}@example.test", self.next_email);
                    self.next_email += 1;
                    placeholder
                });
                sanitized.push_str(placeholder);
            }
            offset = matched.end();
        }
        sanitized.push_str(&self.redact_identity(&value[offset..]));
        PHONE
            .replace_all(&sanitized, |matched: &Captures<'_>| {
                let original = &matched[0];
                let digits: String = original.chars().filter(char::is_ascii_digit).collect();
                let national = digits
                    .strip_prefix("62")
                    .or_else(|| digits.strip_prefix('0'))
                    .unwrap_or(&digits);
                let next = self.phones.len() + 1;
                let national = self
                    .phones
                    .entry(national.to_owned())
                    .or_insert_with(|| format!("81200000{next:03}"));
                let prefix = if original.starts_with("+62") {
                    "+62"
                } else if original.starts_with("62") {
                    "62"
                } else {
                    "0"
                };
                format!("{prefix}{national}")
            })
            .into_owned()
    }

    fn redact_identity(&self, value: &str) -> String {
        let mut value = value.to_owned();
        for (rule, placeholder) in &self.rules {
            if let std::borrow::Cow::Owned(replacement) =
                rule.replace_all(&value, regex::NoExpand(placeholder))
            {
                value = replacement;
            }
        }
        value
    }
}

fn lecturer_names(context: &RecordingContext, document: &Html) -> Vec<String> {
    let mut values = context.lecturers.clone();
    let selector = |value| Selector::parse(value).unwrap();
    values.extend(
        document
            .select(&selector("meta[name=author][content]"))
            .filter_map(|meta| meta.value().attr("content").map(str::to_owned)),
    );
    for table in document.select(&selector("table")) {
        let mut column = None;
        for (index, row) in table.select(&selector("tr")).enumerate() {
            let cells = row
                .child_elements()
                .filter(|cell| matches!(cell.value().name(), "td" | "th"))
                .collect::<Vec<_>>();
            let Some(label) = cells.first().map(|cell| text(*cell).to_lowercase()) else {
                continue;
            };
            let is_header = cells.iter().all(|cell| cell.value().name() == "th");
            if !is_header
                && cells.len() >= 2
                && LECTURER_LABEL.is_match(label.trim_end_matches([' ', ':']))
            {
                let index = if cells.len() >= 3 && matches!(text(cells[1]).as_str(), "" | ":") {
                    2
                } else {
                    1
                };
                values.push(text(cells[index]));
            } else if !is_header && let Some(cell) = column.and_then(|column| cells.get(column)) {
                values.push(text(*cell));
            } else if is_header || index == 0 {
                column = cells.iter().position(|cell| {
                    let header = text(*cell).to_lowercase();
                    ["dosen", "pengampu", "pengajar"]
                        .iter()
                        .any(|word| header.contains(word))
                        && ![
                            "kontak", "email", "e-mail", "telp", "telepon", "nomor", "whatsapp",
                        ]
                        .iter()
                        .any(|word| header.contains(word))
                });
            }
        }
    }
    let mut names = Vec::<String>::new();
    for value in values {
        let name = value.split(',').next().unwrap_or_default().trim();
        if name.chars().filter(|char| char.is_alphabetic()).count() >= 3
            && !name.to_lowercase().starts_with("dosen uji")
            && !names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            names.push(name.to_owned());
        }
    }
    names
}

fn text(element: ElementRef<'_>) -> String {
    element
        .text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn letters(mut index: usize) -> String {
    let mut letters = Vec::new();
    while index > 0 {
        index -= 1;
        letters.push(char::from(b'A' + (index % 26) as u8));
        index /= 26;
    }
    letters.into_iter().rev().collect()
}

fn looks_like_token(value: &str) -> bool {
    value.len() >= 16
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && value.bytes().any(|byte| byte.is_ascii_alphabetic())
        && value.bytes().any(|byte| byte.is_ascii_digit())
}

fn write_capture(directory: &Path, path: &Path, body: &[u8]) -> io::Result<()> {
    let mut dirs = DirBuilder::new();
    dirs.recursive(true);
    let mut file = OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dirs.mode(0o700);
        file.mode(0o600);
    }
    dirs.create(directory)?;
    file.open(path)?.write_all(body)
}

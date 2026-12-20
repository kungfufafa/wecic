use laravel::http::{IntoResponse, Json, Method, Request, Response, UploadedFile};
use regex::{Regex, RegexSet};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{LazyLock, Mutex};

pub type Input = Map<String, Value>;
pub type Uploads = BTreeMap<String, UploadedFile>;
type UploadValidation<'a> = dyn Fn(&UploadedFile) -> Option<String> + Sync + 'a;
type EndpointValidation<'a> = dyn Fn(&str) -> bool + Sync + 'a;

pub struct RequestContext<'a> {
    pub method: Method,
    pub route: Input,
    pub query: Input,
    pub has_campus_session_token: bool,
    pub portal_guard: Option<&'a crate::portal::PortalUrlGuard>,
    pub refreshable_domains: &'a [&'a str],
    pub max_notebook_sources: usize,
    pub max_notebook_course_sources: usize,
    pub max_notebook_upload_kb: usize,
    pub max_notebook_text_chars: usize,
    pub notebook_upload_mimes: &'a str,
    pub validate_notebook_upload: Option<&'a UploadValidation<'a>>,
    pub allows_public_ai_endpoint: Option<&'a EndpointValidation<'a>>,
    pub ai_settings: super::NotebookAiSettingsContext<'a>,
}

impl Default for RequestContext<'_> {
    fn default() -> Self {
        Self {
            method: Method::POST,
            route: Input::new(),
            query: Input::new(),
            has_campus_session_token: false,
            portal_guard: None,
            refreshable_domains: &[],
            max_notebook_sources: 30,
            max_notebook_course_sources: 80,
            max_notebook_upload_kb: 20_480,
            max_notebook_text_chars: 200_000,
            notebook_upload_mimes: "pdf,docx,pptx,txt,md,png,jpg,jpeg",
            validate_notebook_upload: None,
            allows_public_ai_endpoint: None,
            ai_settings: super::NotebookAiSettingsContext::default(),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FormErrors {
    pub errors: BTreeMap<String, Vec<String>>,
    first: Option<String>,
    unauthorized: bool,
}

impl FormErrors {
    pub fn push(&mut self, path: &str, message: impl Into<String>) {
        let message = message.into();
        if self.first.is_none() {
            self.first = Some(message.clone());
        }
        let messages = self.errors.entry(path.into()).or_default();
        if !messages.contains(&message) {
            messages.push(message);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty() && !self.unauthorized
    }

    pub fn status(&self) -> u16 {
        if self.unauthorized { 403 } else { 422 }
    }

    pub fn message(&self) -> &str {
        if self.unauthorized {
            "This action is unauthorized."
        } else {
            self.first.as_deref().unwrap_or("Validation failed.")
        }
    }

    pub fn api_body(&self) -> Value {
        json!({"status": "error", "message": self.message(), "errors": self.errors})
    }
}

pub trait FormRequest: DeserializeOwned + Sized {
    const RULES: &'static [(&'static str, &'static [&'static str])];
    const MESSAGES: &'static [(&'static str, &'static str)];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[];

    fn authorize(_context: &RequestContext<'_>) -> bool {
        true
    }

    fn prepare(_input: &mut Input, _context: &RequestContext<'_>) {}

    fn include(_path: &str, _context: &RequestContext<'_>) -> bool {
        true
    }

    fn after(
        _input: &Input,
        _uploads: &Uploads,
        _context: &RequestContext<'_>,
        _errors: &mut FormErrors,
    ) {
    }

    fn attach(&mut self, _uploads: &Uploads) {}

    fn error_body(errors: &FormErrors, _context: &RequestContext<'_>) -> Value {
        errors.api_body()
    }

    fn validate_input(
        mut input: Input,
        uploads: &Uploads,
        context: &RequestContext<'_>,
    ) -> Result<Self, FormErrors> {
        normalize(&mut input, "");
        Self::prepare(&mut input, context);
        if !Self::authorize(context) {
            return Err(FormErrors {
                unauthorized: true,
                ..FormErrors::default()
            });
        }
        let mut validated = Input::new();
        let mut errors = FormErrors::default();
        let mut excluded = Vec::<String>::new();
        for &(pattern, rules) in Self::RULES {
            if !Self::include(pattern, context) {
                continue;
            }
            for path in expand(&input, pattern) {
                if excluded.iter().any(|parent| {
                    path == *parent
                        || path
                            .strip_prefix(parent)
                            .is_some_and(|s| s.starts_with('.'))
                }) {
                    continue;
                }
                let value = get(&input, &path);
                let file = uploads.get(&path);
                let exists = value.is_some() || file.is_some();
                if rules.contains(&"sometimes") && !exists {
                    continue;
                }
                let mut omit = false;
                for rule in rules {
                    let (name, argument) = rule.split_once(':').unwrap_or((rule, ""));
                    if matches!(name, "sometimes" | "nullable") {
                        continue;
                    }
                    let (other, options) = argument.split_once(',').unwrap_or((argument, ""));
                    let other_value = get(&input, other);
                    let other_filled = filled(other_value);
                    let other_exists = other_value.is_some();
                    if (name == "exclude_with" && other_exists)
                        || (name == "exclude_without" && !other_exists)
                    {
                        excluded.push(path.clone());
                        remove(&mut validated, &path);
                        omit = true;
                        break;
                    }
                    let implicit = matches!(
                        name,
                        "required"
                            | "required_if"
                            | "required_if_absent"
                            | "required_with"
                            | "required_without"
                            | "accepted"
                            | "present"
                            | "prohibited_unless"
                    );
                    if !implicit
                        && (!exists
                            || (rules.contains(&"nullable")
                                && value == Some(&Value::Null)
                                && file.is_none())
                            || value
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.trim().is_empty()))
                    {
                        continue;
                    }
                    let filled_here = file.is_some() || filled(value);
                    let text = value.and_then(Value::as_str);
                    let size = || size(value, file, rules);
                    let arg = || limit(argument, &input, context);
                    let matches_other = other_value
                        .and_then(Value::as_str)
                        .is_some_and(|v| options.split(',').any(|option| option == v));
                    let valid = match name {
                        "required" => filled_here,
                        "present" => exists,
                        "accepted" => accepted(value),
                        "required_if" => !matches_other || filled_here,
                        "required_if_absent" => {
                            argument.split(',').any(|key| get(&input, key).is_some()) || filled_here
                        }
                        "required_with" => !other_filled || filled_here,
                        "required_without" => other_filled || filled_here,
                        "prohibited_unless" => matches_other || !filled_here,
                        "exclude_with" | "exclude_without" => true,
                        "array" => value.is_some_and(|v| {
                            if argument.is_empty() {
                                v.is_array() || v.is_object()
                            } else {
                                v.as_object().is_some_and(|map| {
                                    map.keys().all(|key| {
                                        argument.split(',').any(|allowed| allowed == key)
                                    })
                                }) || (v.is_array() && v.as_array().is_some_and(Vec::is_empty))
                            }
                        }),
                        "string" => text.is_some(),
                        "integer" => integer(value).is_some(),
                        "numeric" => numeric(value).is_some(),
                        "boolean" => boolean(value).is_some(),
                        "min" => size() >= arg(),
                        "max" => size() <= arg(),
                        "between" => {
                            size() >= limit(other, &input, context)
                                && size() <= limit(options, &input, context)
                        }
                        "digits_between" => scalar(value).is_some_and(|text| {
                            let len = text.len() as f64;
                            text.bytes().all(|c| c.is_ascii_digit())
                                && len >= limit(other, &input, context)
                                && len <= limit(options, &input, context)
                        }),
                        "regex" => scalar(value).is_some_and(|s| regex_matches(argument, &s)),
                        "in" => scalar(value).is_some_and(|v| {
                            if argument == "@refreshable" {
                                context.refreshable_domains.contains(&v.as_str())
                            } else {
                                argument.split(',').any(|allowed| allowed == v)
                            }
                        }),
                        "confirmed" => get(&input, &format!("{path}_confirmation")) == value,
                        "different" => other_value != value,
                        "distinct" => !expand(&input, pattern)
                            .iter()
                            .any(|p| p != &path && loosely_equal(get(&input, p), value)),
                        "lte" => numeric(value)
                            .zip(numeric(other_value))
                            .is_some_and(|(a, b)| a <= b),
                        "file" => file.is_some(),
                        "mimes" => file.is_some_and(|f| {
                            allowed_mime(
                                f,
                                if argument == "@upload_mimes" {
                                    context.notebook_upload_mimes
                                } else {
                                    argument
                                },
                            )
                        }),
                        "date" => text.is_some_and(valid_date),
                        "url" => text.is_some_and(|v| {
                            reqwest::Url::parse(v)
                                .is_ok_and(|url| url.scheme() == argument && url.host().is_some())
                        }),
                        "campus_file" => text.is_none_or(|v| {
                            context
                                .portal_guard
                                .is_some_and(|guard| guard.campus_file_url(v).is_some())
                        }),
                        "public_endpoint" => text.is_none_or(|v| {
                            context
                                .allows_public_ai_endpoint
                                .is_some_and(|allows| allows(v))
                        }),
                        _ => unreachable!("unknown FormRequest rule: {rule}"),
                    };
                    if !valid {
                        let name = if name == "required_if_absent" {
                            "required"
                        } else {
                            name
                        };
                        let key = format!("{path}.{name}");
                        let attribute = Self::ATTRIBUTES
                            .iter()
                            .find(|(p, _)| matches_pattern(p, &path))
                            .map_or_else(|| path.replace('_', " "), |(_, label)| (*label).into());
                        let message = Self::MESSAGES
                            .iter()
                            .find(|(candidate, _)| *candidate == key)
                            .or_else(|| {
                                Self::MESSAGES
                                    .iter()
                                    .find(|(candidate, _)| matches_pattern(candidate, &key))
                            })
                            .map_or_else(
                                || {
                                    default_message(
                                        name, &attribute, argument, &input, rules, context,
                                    )
                                },
                                |(_, message)| message.to_string(),
                            );
                        let message = substitute(message, &input, context);
                        errors.push(&path, message);
                        if implicit && !filled_here {
                            break;
                        }
                    }
                }
                if !omit && let Some(value) = value {
                    let value = if rules.contains(&"integer") {
                        integer(Some(value)).map_or_else(|| value.clone(), Value::from)
                    } else if rules.contains(&"numeric") {
                        numeric(Some(value)).map_or_else(|| value.clone(), Value::from)
                    } else if rules.contains(&"accepted") && accepted(Some(value)) {
                        Value::Bool(true)
                    } else if rules.contains(&"boolean") {
                        boolean(Some(value)).map_or_else(|| value.clone(), Value::Bool)
                    } else {
                        value.clone()
                    };
                    set(&mut validated, &path, value);
                }
            }
        }
        Self::after(&input, uploads, context, &mut errors);
        if !errors.is_empty() {
            return Err(errors);
        }
        for &(path, rules) in Self::RULES {
            let collection = format!("{path}.*");
            let list =
                path != "form_values" && Self::RULES.iter().any(|(child, _)| *child == collection);
            let object =
                path == "shortcut_context" || rules.iter().any(|rule| rule.starts_with("array:"));
            match get(&validated, path) {
                Some(Value::Object(values)) if list => {
                    let mut entries: Vec<_> = values.iter().collect();
                    if entries.iter().all(|(key, _)| key.parse::<usize>().is_ok()) {
                        entries.sort_by_key(|(key, _)| key.parse::<usize>().unwrap());
                    }
                    let values = entries
                        .into_iter()
                        .map(|(_, value)| value.clone())
                        .collect();
                    set(&mut validated, path, Value::Array(values));
                }
                Some(Value::Array(values)) if object && values.is_empty() => {
                    set(&mut validated, path, Value::Object(Input::new()));
                }
                _ => {}
            }
        }
        let mut data: Self = serde_json::from_value(Value::Object(validated)).map_err(|error| {
            let mut errors = FormErrors::default();
            errors.push("input", format!("Invalid validated input: {error}"));
            errors
        })?;
        data.attach(uploads);
        Ok(data)
    }

    fn validate_json(input: Input, context: &RequestContext<'_>) -> Result<Self, FormErrors> {
        Self::validate_input(input, &Uploads::new(), context)
    }

    /// Validate a loaded Laravel request. The caller provides the owner- and
    /// configuration-dependent guards and limits in the context.
    fn from_http(
        request: Request,
        context: RequestContext<'_>,
    ) -> impl Future<Output = Result<Self, Response>> + Send {
        from_http::<Self>(request, context)
    }
}

async fn from_http<T: FormRequest>(
    request: Request,
    mut context: RequestContext<'_>,
) -> Result<T, Response> {
    context.method = request.method().clone();
    for field in ["id", "meeting_id"] {
        if let Some(value) = request.route(field) {
            context.route.insert(field.into(), Value::from(value));
        }
    }
    if let Some(query) = request.uri().query()
        && let Ok(url) = reqwest::Url::parse(&format!("https://localhost/?{query}"))
    {
        context.query.extend(
            url.query_pairs()
                .map(|(key, value)| (key.into_owned(), Value::from(value.into_owned()))),
        );
    }
    if let Ok(session) = request.session() {
        context.has_campus_session_token = session
            .get::<Value>("campus_session_token")
            .is_some_and(|value| !value.is_null());
    }
    if !T::authorize(&context) {
        let failure = FormErrors {
            unauthorized: true,
            ..FormErrors::default()
        };
        return Err(Json(T::error_body(&failure, &context)).with_status(failure.status()));
    }
    let mut input = context.query.clone();
    input.extend(
        request
            .parse::<Input>()
            .map_err(IntoResponse::into_response)?,
    );
    let mut uploads = Uploads::new();
    for (field, file) in [
        (
            "file",
            if T::RULES
                .iter()
                .any(|(path, rules)| *path == "file" && rules.contains(&"file"))
            {
                request
                    .validate::<SourceUpload>()
                    .await
                    .ok()
                    .and_then(|input| input.file)
            } else {
                None
            },
        ),
        (
            "attachment",
            if T::RULES
                .iter()
                .any(|(path, rules)| *path == "attachment" && rules.contains(&"file"))
            {
                request
                    .validate::<AttachmentUpload>()
                    .await
                    .ok()
                    .and_then(|input| input.attachment)
            } else {
                None
            },
        ),
    ] {
        if let Some(file) = file {
            uploads.insert(field.into(), file);
        }
    }
    T::validate_input(input, &uploads, &context)
        .map_err(|errors| Json(T::error_body(&errors, &context)).with_status(errors.status()))
}

#[laravel::input]
#[validate(anyone)]
struct SourceUpload {
    file: Option<UploadedFile>,
}

#[laravel::input]
#[validate(anyone)]
struct AttachmentUpload {
    attachment: Option<UploadedFile>,
}

pub fn get<'a>(input: &'a Input, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut value = input.get(parts.next()?)?;
    for part in parts {
        value = match value {
            Value::Array(values) => values.get(part.parse::<usize>().ok()?)?,
            Value::Object(values) => values.get(part)?,
            _ => return None,
        }
    }
    Some(value)
}

fn edit_nested(current: &mut Value, path: &str, replacement: Option<Value>) {
    if let Some((head, rest)) = path.split_once('.') {
        match current {
            Value::Object(map) => {
                if let Some(child) = map.get_mut(head) {
                    edit_nested(child, rest, replacement);
                }
            }
            Value::Array(values) => {
                if let Ok(index) = head.parse::<usize>()
                    && let Some(child) = values.get_mut(index)
                {
                    edit_nested(child, rest, replacement);
                }
            }
            _ => {}
        }
    } else if let Value::Object(map) = current {
        if let Some(value) = replacement {
            map.insert(path.into(), value);
        } else {
            map.remove(path);
        }
    } else if let Value::Array(values) = current
        && let Ok(index) = path.parse::<usize>()
        && let Some(value) = values.get_mut(index)
    {
        *value = replacement.unwrap_or(Value::Null);
    }
}

fn set(input: &mut Input, path: &str, value: Value) {
    if let Some((root, rest)) = path.split_once('.') {
        if let Some(parent) = input.get_mut(root) {
            edit_nested(parent, rest, Some(value));
        }
    } else {
        input.insert(path.into(), value);
    }
}

fn remove(input: &mut Input, path: &str) {
    if let Some((root, rest)) = path.split_once('.') {
        if let Some(parent) = input.get_mut(root) {
            edit_nested(parent, rest, None);
        }
    } else {
        input.remove(path);
    }
}

fn expand(input: &Input, pattern: &str) -> Vec<String> {
    let mut paths = vec![String::new()];
    for part in pattern.split('.') {
        paths = paths
            .into_iter()
            .flat_map(|prefix| {
                let child = |key: &str| {
                    if prefix.is_empty() {
                        key.to_owned()
                    } else {
                        format!("{prefix}.{key}")
                    }
                };
                if part != "*" {
                    return vec![child(part)];
                }
                match get(input, &prefix) {
                    Some(Value::Array(values)) => {
                        (0..values.len()).map(|i| child(&i.to_string())).collect()
                    }
                    Some(Value::Object(values)) => values.keys().map(|key| child(key)).collect(),
                    _ => Vec::new(),
                }
            })
            .collect();
    }
    paths
}

fn normalize(input: &mut Input, prefix: &str) {
    fn walk(value: &mut Value, path: &str) {
        match value {
            Value::Object(map) => normalize(map, path),
            Value::Array(values) => {
                for (index, value) in values.iter_mut().enumerate() {
                    walk(value, &format!("{path}.{index}"));
                }
            }
            Value::String(text) => {
                if !matches!(
                    path,
                    "password" | "password_confirmation" | "current_password"
                ) && !super::portal_password_trim_exceptions().contains(&path)
                {
                    *text = text
                        .trim_matches(|c: char| c.is_whitespace() || c == '\0')
                        .to_owned();
                }
                if text.is_empty() {
                    *value = Value::Null;
                }
            }
            _ => {}
        }
    }
    for (key, value) in input {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        walk(value, &path);
    }
}

pub fn filled(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Array(values)) => !values.is_empty(),
        Some(Value::Object(values)) => !values.is_empty(),
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => true,
    }
}

pub fn integer(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64().or_else(|| {
            let n = n.as_f64()?;
            (n.fract() == 0.0 && n >= i64::MIN as f64 && n < -(i64::MIN as f64)).then_some(n as i64)
        }),
        Value::String(s) => {
            let digits = s.trim().trim_start_matches(['+', '-']);
            if digits.starts_with('0') && digits.len() > 1 {
                return None;
            }
            s.trim().parse().ok()
        }
        Value::Bool(true) => Some(1),
        _ => None,
    }
}

fn numeric(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        _ => None,
    }
}

fn boolean(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "0" || s == "1" => Some(s == "1"),
        Value::Number(n) if n.is_i64() && matches!(n.as_i64(), Some(0 | 1)) => {
            Some(n.as_i64() == Some(1))
        }
        _ => None,
    }
}

fn accepted(value: Option<&Value>) -> bool {
    boolean(value) == Some(true)
        || value
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "yes" | "on" | "true"))
}

fn scalar(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(if *b { "1" } else { "" }.into()),
        _ => None,
    }
}

fn loosely_equal(a: Option<&Value>, b: Option<&Value>) -> bool {
    if let (Some(a), Some(b)) = (integer(a), integer(b)) {
        a == b
    } else {
        a == b || numeric(a).zip(numeric(b)).is_some_and(|(a, b)| a == b)
    }
}

fn size(value: Option<&Value>, file: Option<&UploadedFile>, rules: &[&str]) -> f64 {
    if let Some(file) = file {
        return file.size() as f64 / 1024.0;
    }
    if (rules.contains(&"integer") || rules.contains(&"numeric"))
        && let Some(value) = numeric(value)
    {
        return value;
    }
    match value {
        Some(Value::Array(values)) => values.len() as f64,
        Some(Value::Object(values)) => values.len() as f64,
        _ => scalar(value).map_or(0.0, |s| s.chars().count() as f64),
    }
}

fn limit(argument: &str, input: &Input, context: &RequestContext<'_>) -> f64 {
    match argument {
        "@sources" => 60
            .max(context.max_notebook_sources)
            .max(context.max_notebook_course_sources) as f64,
        "@upload" => context.max_notebook_upload_kb as f64,
        "@text" => context.max_notebook_text_chars as f64,
        "@practice" => {
            if get(input, "kind").and_then(Value::as_str) == Some("flashcards") {
                20.0
            } else {
                15.0
            }
        }
        _ => argument.parse().expect("valid FormRequest rule size"),
    }
}

fn substitute(message: String, input: &Input, context: &RequestContext<'_>) -> String {
    if message.contains(":upload_mb") {
        let mb = (context.max_notebook_upload_kb as f64 / 1024.0).round();
        message.replace(":upload_mb", &mb.to_string())
    } else if message.contains(":practice_limit") {
        let label = match get(input, "kind").and_then(Value::as_str) {
            Some("summary") => "ringkasan",
            Some("study_guide") => "panduan belajar",
            Some("assignment_plan") => "kerangka tugas",
            Some("faq") => "tanya jawab (faq)",
            Some("glossary") => "glosarium",
            Some("quiz") => "kuis",
            Some("flashcards") => "flashcard",
            Some("mind_map") => "peta konsep",
            _ => "jenis ini",
        };
        message
            .replace(
                ":practice_limit",
                &limit("@practice", input, context).to_string(),
            )
            .replace(":studio_kind", label)
    } else {
        message
    }
}

fn regex_matches(pattern: &'static str, value: &str) -> bool {
    static REGEXES: LazyLock<Mutex<HashMap<&'static str, Regex>>> = LazyLock::new(Mutex::default);
    let mut regexes = REGEXES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    regexes
        .entry(pattern)
        .or_insert_with(|| Regex::new(pattern).expect("valid FormRequest regex"))
        .is_match(value)
}

fn matches_pattern(pattern: &str, value: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == value;
    }
    static PATTERNS: LazyLock<Mutex<HashMap<String, RegexSet>>> = LazyLock::new(Mutex::default);
    let mut patterns = PATTERNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    patterns
        .entry(pattern.into())
        .or_insert_with(|| {
            RegexSet::new([format!("^{}$", regex::escape(pattern).replace(r"\*", ".*"))])
                .expect("valid message wildcard")
        })
        .is_match(value)
}

fn allowed_mime(file: &UploadedFile, extensions: &str) -> bool {
    let mime = file.content_type();
    let allowed = |name| extensions.split(',').any(|ext| ext == name);
    if file.client_extension().is_some_and(|ext| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "php" | "php3" | "php4" | "php5" | "php7" | "php8" | "phtml" | "phar"
        )
    }) {
        return false;
    }
    match mime {
        Some("application/pdf") => allowed("pdf"),
        Some("application/zip") => allowed("zip"),
        Some("application/vnd.rar" | "application/x-rar-compressed") => allowed("rar"),
        Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document") => {
            allowed("docx")
        }
        Some("application/vnd.openxmlformats-officedocument.presentationml.presentation") => {
            allowed("pptx")
        }
        Some("image/png") => allowed("png"),
        Some("image/jpeg") => allowed("jpg") || allowed("jpeg"),
        Some("text/plain" | "text/markdown") => allowed("txt") || allowed("md"),
        None if allowed("txt") || allowed("md") => std::fs::read_to_string(file.path())
            .is_ok_and(|text| !text.is_empty() && !text.contains('\0')),
        _ => false,
    }
}

fn valid_date(s: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(s).is_ok()
        || [
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%d %H:%M",
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%dT%H:%M",
        ]
        .iter()
        .any(|format| chrono::NaiveDateTime::parse_from_str(s, format).is_ok())
        || [
            "%Y-%m-%d",
            "%Y/%m/%d",
            "%m/%d/%Y",
            "%d-%m-%Y",
            "%B %d, %Y",
            "%d %B %Y",
        ]
        .iter()
        .any(|format| chrono::NaiveDate::parse_from_str(s, format).is_ok())
}

fn default_message(
    name: &str,
    attribute: &str,
    arg: &str,
    input: &Input,
    rules: &[&str],
    context: &RequestContext<'_>,
) -> String {
    let unit = if rules.contains(&"string") {
        " characters"
    } else if rules.iter().any(|r| r.starts_with("array")) {
        " items"
    } else if rules.contains(&"file") {
        " kilobytes"
    } else {
        ""
    };
    match name {
        "required" => format!("The {attribute} field is required."),
        "present" => format!("The {attribute} field must be present."),
        "string" => format!("The {attribute} field must be a string."),
        "integer" => format!("The {attribute} field must be an integer."),
        "numeric" => format!("The {attribute} field must be a number."),
        "boolean" => format!("The {attribute} field must be true or false."),
        "accepted" => format!("The {attribute} field must be accepted."),
        "array" => format!("The {attribute} field must be an array."),
        "in" => format!("The selected {attribute} is invalid."),
        "date" => format!("The {attribute} field must be a valid date."),
        "min" => format!("The {attribute} field must be at least {}{unit}.", limit(arg, input, context)),
        "max" => format!("The {attribute} field must not be greater than {}{unit}.", limit(arg, input, context)),
        "regex" => format!("The {attribute} field format is invalid."),
        "campus_file" => "Tautan unduhan tidak valid. Hanya file materi, soal, tugas, dan dokumen kampus yang bisa diunduh.".into(),
        "public_endpoint" => "Alamat layanan harus HTTPS dan bisa dijangkau dari internet (bukan localhost atau jaringan lokal).".into(),
        _ => format!("The {attribute} field is invalid."),
    }
}

pub fn alias(input: &mut Input, field: &str, alternatives: &[&str]) {
    if !input.contains_key(field) {
        let value = alternatives
            .iter()
            .find_map(|name| get(input, name))
            .cloned()
            .unwrap_or(Value::Null);
        input.insert(field.to_owned(), value);
    }
}

pub fn route_value(input: &mut Input, key: &str, context: &RequestContext<'_>) {
    if let Some(value) = context.route.get(key) {
        input.insert(key.into(), value.clone());
    } else {
        alias(input, key, &[]);
    }
}

pub fn portal_form_values(input: &mut Input) {
    fn flatten(values: Input) -> Input {
        let mut normalized = Input::new();
        for (mut name, value) in values {
            if let Value::Object(children) = value {
                for (child, value) in flatten(children) {
                    let key = if let Some((base, rest)) = child.split_once('[') {
                        format!("{name}[{base}][{rest}")
                    } else {
                        format!("{name}[{child}]")
                    };
                    normalized.insert(key, value);
                }
            } else {
                let opens = name.bytes().filter(|&c| c == b'[').count();
                let closes = name.bytes().filter(|&c| c == b']').count();
                name.extend(std::iter::repeat_n(']', opens.saturating_sub(closes)));
                normalized.insert(name, value);
            }
        }
        normalized
    }
    let value = input
        .remove("form_values")
        .unwrap_or_else(|| Value::Object(Input::new()));
    input.insert(
        "form_values".into(),
        match value {
            Value::Object(values) => Value::Object(flatten(values)),
            other => other,
        },
    );
}

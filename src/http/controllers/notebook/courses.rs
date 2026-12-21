use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use jiff::ToSpan;
use laravel::db::{self, values};
use laravel::http::{Request, Response};
use laravel::queue::{Queueable, job};
use laravel::{Result, cache, crypt, report};
use md5::Md5;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::portal::PortalConfig;
use crate::http::middleware::{EnsurePortalOnline, PortalSession};
use crate::models::{
    Notebook, NotebookDismissal, NotebookSource, PortalArchiveVersion, PortalArchivedFile,
};
use crate::notebook::documents::SourcePage;
use crate::portal::{PortalClient, PortalConnection, PortalError, PortalSessionManager};
use crate::snapshots::{
    ArchivedFileStore, DatasetAccess, DatasetBuilder, DatasetKey, DatasetRepository,
    PortalDatasetBuilder, Snapshot, SnapshotError, SnapshotSource, blob_path,
};

use super::{
    auth::owner, finish, ingestion, input, invalid, iso, library, notebooks, owned_notebook,
    route_id, status,
};

static TOPIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:Pokok\s+Bahasan|Materi|Topik)\s*:\s*").unwrap());
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)pertemuan\s*(?:ke\s*)?-?\s*(\d{1,2})").unwrap());
static CLASS_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Kelas\s+([^>]+?)(?:\s*>|$)").unwrap());
const FULL: &str = "Notebook mata kuliah ini sudah mencapai batas jumlah sumber. Hapus sumber yang tidak perlu dulu.";

pub(super) fn enabled() -> bool {
    let config = library::limits();
    config.enabled && config.course_notebooks.enabled
}

fn scalar(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_number().map(ToString::to_string))
        .filter(|text| !text.is_empty() && text != "0")
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && *text != ":")
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn params(params: &Value) -> Value {
    Value::Object(
        params
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| {
                scalar(value).map(|value| (key.clone(), Value::String(value)))
            })
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect(),
    )
}

fn snapshot_key(owner: &str, dataset: &str, parameters: &Value) -> String {
    let normalized = parameters
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let value = match value {
                Value::Null => return None,
                Value::String(text) if text.is_empty() => return None,
                Value::Bool(flag) => json!(if *flag { "1" } else { "" }),
                Value::Number(number) => json!(number.to_string()),
                _ => value.clone(),
            };
            Some((key, value))
        })
        .collect::<BTreeMap<_, _>>();
    let json = if normalized.is_empty() {
        "[]".into()
    } else {
        serde_json::to_string(&normalized).expect("snapshot parameters are JSON values")
    };
    let mut escaped = String::new();
    for unit in json.encode_utf16() {
        match unit {
            0x2f => escaped.push_str(r"\/"),
            0..=0x7f => escaped.push(unit as u8 as char),
            _ => write!(escaped, "\\u{unit:04x}").expect("writing to a String cannot fail"),
        }
    }
    let hash = Md5::digest(escaped);
    format!(
        "portal_snapshot_{:x}",
        Md5::digest(format!("{owner}|{dataset}|{hash:x}"))
    )
}

async fn snapshot(owner: &str, dataset: &str, parameters: &Value) -> Result<Option<Value>> {
    Ok(
        cache::get::<Value>(&snapshot_key(owner, dataset, parameters))
            .await?
            .and_then(|mut snapshot| snapshot.get_mut("data").map(Value::take))
            .filter(|data| !data.is_null()),
    )
}

async fn archive(owner: &str, dataset: &str, parameters: &Value) -> Result<Option<Value>> {
    let parameters = params(parameters);
    let config = laravel::config();
    if !config.section::<PortalConfig>().archive.enabled || !owner.starts_with("student_") {
        return Ok(None);
    }
    let versions = PortalArchiveVersion::query()
        .filter(
            PortalArchiveVersion::for_owner(owner)
                & PortalArchiveVersion::dataset.eq(dataset)
                & PortalArchiveVersion::trusted(),
        )
        .order_by(PortalArchiveVersion::trusted_at.desc())
        .order_by(PortalArchiveVersion::id.desc())
        .get()
        .await?;
    Ok(versions
        .into_iter()
        .find(|version| params(version.params.as_ref().unwrap_or(&Value::Null)) == parameters)
        .map(|version| version.payload.into_inner()))
}

async fn classes(owner: &str) -> Result<Vec<Value>> {
    for dataset in ["classes", "lms_classes"] {
        if let Some(mut data) = snapshot(owner, dataset, &Value::Null).await?
            && let Value::Array(items) = data["classes"].take()
            && !items.is_empty()
        {
            return Ok(items);
        }
    }
    Ok(archive(owner, "classes", &Value::Null)
        .await?
        .and_then(|mut data| data["classes"].take().as_array().cloned())
        .unwrap_or_default())
}

fn describe(row: &Value) -> Option<(String, Value)> {
    let params = &row["join_link"]["params"];
    let key = scalar(&params["course_id"]).filter(|key| digits(key))?;
    let parameters =
        json!({"id":scalar(&params["id"]),"dosen_id":scalar(&params["dosen_id"]),"course_id":key});
    Some((
        key,
        json!({
            "course_name":nonblank(&row["course_info"]["name"]),
            "course_code":nonblank(&row["course_info"]["code"]),
            "lecturer_name":nonblank(&row["lecturer_info"]["name"]),
            "class_params":self::params(&parameters)
        }),
    ))
}

async fn course_description(owner: &str, key: &str) -> Result<Option<Value>> {
    Ok(classes(owner)
        .await?
        .iter()
        .filter_map(describe)
        .find_map(|(course, value)| (course == key).then_some(value)))
}

pub(super) async fn provision(owner: &str) -> Result<()> {
    if !enabled() || !owner.starts_with("student_") {
        return Ok(());
    }
    let mut seen = HashSet::new();
    for (key, details) in classes(owner).await?.iter().filter_map(describe) {
        if seen.insert(key.clone()) {
            let (notebook, _) = course_notebook(owner, &key, &details).await?;
            attach_rps(&notebook).await?;
        }
    }
    Ok(())
}

async fn course_notebook(owner: &str, key: &str, details: &Value) -> Result<(Notebook, bool)> {
    let existing = Notebook::query()
        .filter(Notebook::for_owner(owner) & Notebook::course(key))
        .first()
        .await?;
    let fallback = format!("Mata kuliah {key}");
    let title: String = nonblank(&details["course_name"])
        .unwrap_or(&fallback)
        .chars()
        .take(120)
        .collect();
    let now = laravel::now().timestamp();
    let (id, created) = if let Some(notebook) = &existing {
        (notebook.id, false)
    } else {
        (db::table("notebooks").insert_get_id(values! {
            "owner_hash":owner,"kind":Notebook::KIND_COURSE,"course_key":key,"title":title.as_str(),
            "created_at":now,"updated_at":now,
        },"id").await?,true)
    };
    let mut fields = values! {};
    let mut dirty = false;
    for (field, previous, max) in [
        (
            "course_name",
            existing
                .as_ref()
                .and_then(|note| note.course_name.as_deref()),
            255,
        ),
        (
            "course_code",
            existing
                .as_ref()
                .and_then(|note| note.course_code.as_deref()),
            32,
        ),
        (
            "lecturer_name",
            existing
                .as_ref()
                .and_then(|note| note.lecturer_name.as_deref()),
            255,
        ),
    ] {
        if previous.is_none_or(str::is_empty)
            && let Some(value) = nonblank(&details[field])
        {
            fields = fields.set(field, value.chars().take(max).collect::<String>());
            dirty = true;
        }
    }
    if let Some(parameters) = details
        .get("class_params")
        .filter(|value| value.as_object().is_some_and(|value| !value.is_empty()))
        && existing
            .as_ref()
            .and_then(|note| note.class_params.as_ref())
            .is_none_or(|value| value.as_object().is_none_or(|value| value.is_empty()))
    {
        fields = fields.set("class_params", parameters.clone());
        dirty = true;
    }
    if existing.as_ref().is_some_and(|note| note.title == fallback) && title != fallback {
        fields = fields.set("title", title);
        dirty = true;
    }
    if dirty {
        db::table("notebooks")
            .filter(Notebook::id.eq(id))
            .update(fields.set("updated_at", now))
            .await?;
    } else if let Some(notebook) = existing {
        return Ok((notebook, created));
    }
    Ok((
        Notebook::find(id)
            .await?
            .ok_or_else(|| laravel::abort(404))?,
        created,
    ))
}

async fn archived_name(owner: &str, key: &str) -> Result<Option<String>> {
    Ok(PortalArchivedFile::query()
        .filter(
            PortalArchivedFile::for_owner(owner)
                & PortalArchivedFile::course_key.eq(key)
                & PortalArchivedFile::course_name.is_not_null(),
        )
        .first()
        .await?
        .and_then(|file| file.course_name))
}

async fn attach_rps(notebook: &Notebook) -> Result<Vec<i64>> {
    let Some(key) = &notebook.course_key else {
        return Ok(Vec::new());
    };
    let files = PortalArchivedFile::query()
        .filter(
            PortalArchivedFile::for_owner(&notebook.owner_hash)
                & PortalArchivedFile::course_key.eq(key.as_str())
                & PortalArchivedFile::kind.eq("rps"),
        )
        .get()
        .await?;
    let mut ids = Vec::new();
    for file in files {
        if let Some(id) = ingestion::add_archive(notebook, &file, false).await? {
            ids.push(id);
        }
    }
    Ok(ids)
}

pub(crate) async fn store(mut request: Request) -> Response {
    let result = async {
        let body = input(&mut request).await?;
        let key = match body["course_key"].as_str().map(str::trim) {
            None if body["course_key"].is_null() => return Ok(invalid(&[("course_key","Mata kuliah belum dipilih.")])),
            Some("") => return Ok(invalid(&[("course_key","Mata kuliah belum dipilih.")])),
            Some(key) if digits(key) && key.len() <= 64 => key,
            _ => return Ok(invalid(&[("course_key","Mata kuliah tidak valid.")])),
        };
        let owner = owner(&request).await?;
        let details = match course_description(&owner,key).await? {
            Some(details) => details,
            None if Notebook::query().filter(Notebook::for_owner(&owner) & Notebook::course(key)).exists().await? => Value::Null,
            None => {
                let Some(name) = archived_name(&owner,key).await? else {
                    return Ok(status(404,"Mata kuliah ini tidak ada di daftar kelasmu. Buka halaman Kuliah dulu agar daftar kelas tersimpan.",None));
                };
                json!({"course_name":name})
            }
        };
        let (notebook,created) = course_notebook(&owner,key,&details).await?;
        Ok(status(if created { 201 } else { 200 },if created { "Notebook mata kuliah dibuat." } else { "Notebook mata kuliah dibuka." },
            Some(json!({"notebook":notebooks::payload(&notebook).await?,"created":created}))))
    }.await;
    finish(result, "Gagal membuka notebook mata kuliah")
}

pub(super) async fn archived_courses(owner: &str) -> Result<Vec<Value>> {
    let files = PortalArchivedFile::query()
        .filter(PortalArchivedFile::for_owner(owner))
        .order_by(PortalArchivedFile::course_name.asc())
        .order_by(PortalArchivedFile::meeting_number.asc())
        .order_by(PortalArchivedFile::kind.asc())
        .get()
        .await?;
    let mut groups = Vec::<Value>::new();
    let mut indices = HashMap::new();
    for file in files {
        let i = *indices.entry(file.course_key.clone()).or_insert_with(|| {
            groups.push(json!({"course_key":file.course_key,"course_name":null,"files":[]}));
            groups.len() - 1
        });
        if groups[i]["course_name"].is_null()
            && file
                .course_name
                .as_ref()
                .is_some_and(|value| !value.is_empty())
        {
            groups[i]["course_name"] = json!(file.course_name);
        }
        let label = match file.kind.as_str() {
            "modul" => "Materi",
            "latihan" => "Latihan / tugas",
            "rps" => "RPS",
            other => other,
        };
        if let Some(items) = groups[i]["files"].as_array_mut() {
            items.push(json!({"id":file.id,"course_key":file.course_key,"course_name":file.course_name,"meeting_id":file.meeting_id,
                "meeting_number":file.meeting_number,"kind":file.kind,"title":file.title,"filename":file.filename,"mime":file.mime,
                "size":file.size,"archived_at":iso(file.archived_at),"download_url":format!("/api/archive/files/{}",file.id),"kind_label":label}));
        }
    }
    Ok(groups)
}

fn meeting_params(material: &Value) -> Option<(String, String)> {
    let href = html_escape::decode_html_entities(material["join_link"]["href"].as_str()?);
    let (_, query) = href.split_once('?')?;
    let pairs =
        url::form_urlencoded::parse(query.split('#').next()?.as_bytes()).collect::<HashMap<_, _>>();
    let id = pairs.get("id").filter(|value| digits(value))?;
    let course = pairs
        .get("courses_id")
        .or_else(|| pairs.get("course_id"))
        .filter(|value| digits(value))?;
    Some((id.to_string(), course.to_string()))
}

fn clean(value: &str) -> &str {
    let value = value.trim();
    if let Some(prefix) = TOPIC.find(value) {
        value[prefix.end()..].trim()
    } else {
        value
    }
}

pub(super) async fn meeting_payload(notebook: &Notebook) -> Result<Value> {
    let mut result = json!({"available":false,"meetings":[]});
    let Some(parameters) = &notebook.class_params else {
        return Ok(result);
    };
    if parameters["id"].is_null() {
        return Ok(result);
    }
    let owner = &notebook.owner_hash;
    let detail = match snapshot(owner, "class_detail", parameters).await? {
        Some(detail) => Some(detail),
        None => archive(owner, "class_detail", parameters).await?,
    };
    let Some(detail) = detail else {
        return Ok(result);
    };
    let mut counts = HashMap::<String, u64>::new();
    if let Some(key) = &notebook.course_key {
        for id in PortalArchivedFile::query()
            .filter(
                PortalArchivedFile::for_owner(owner)
                    & PortalArchivedFile::course_key.eq(key.as_str()),
            )
            .pluck::<_, Option<String>>(PortalArchivedFile::meeting_id)
            .await?
            .into_iter()
            .flatten()
        {
            *counts.entry(id).or_default() += 1;
        }
    }
    let added = notebook
        .meeting_sources()
        .pluck::<_, Option<String>>(NotebookSource::meeting_id)
        .await?
        .into_iter()
        .flatten()
        .collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    let mut meetings = Vec::new();
    for (index, material) in detail["course_materials"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let Some((id, course)) = meeting_params(material) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let number = material["meeting_number"].as_i64();
        let fallback = format!("Pertemuan {}", number.unwrap_or(index as i64 + 1));
        let title = material["title"]
            .as_str()
            .map(clean)
            .filter(|value| !value.is_empty())
            .unwrap_or(&fallback);
        meetings.push(json!({
            "meeting_id":id,"courses_id":course,"meeting_number":number,"title":title,
            "date":material["date"].as_str().filter(|value| !value.is_empty()),
            "time":material["time"].as_str().filter(|value| !value.is_empty()),
            "description":nonblank(&material["description"]).map(|value| value.chars().take(300).collect::<String>()),
            "meeting_url":format!("/meeting/{id}?courses_id={course}"),
            "added":added.contains(&id),"archived_files":counts.get(&id).copied().unwrap_or(0),
        }));
    }
    result["available"] = json!(true);
    result["meetings"] = json!(meetings);
    Ok(result)
}

pub(crate) async fn meetings(request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request, "notebook") else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let Some(notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        if notebook.kind != Notebook::KIND_COURSE {
            return Ok(status(
                422,
                "Hanya notebook mata kuliah yang punya daftar pertemuan.",
                None,
            ));
        }
        Ok(status(
            200,
            "Meetings retrieved",
            Some(meeting_payload(&notebook).await?),
        ))
    }
    .await;
    finish(result, "Gagal memuat daftar pertemuan")
}

fn portal() -> Result<(PortalConfig, PortalClient, PortalSessionManager)> {
    let config = laravel::config().section::<PortalConfig>().clone();
    let client = PortalClient::new(config.clone())?;
    Ok((config, client.clone(), PortalSessionManager::new(client)))
}

async fn connection(manager: &PortalSessionManager, token: &str) -> Result<PortalConnection> {
    manager
        .connection(token)
        .await?
        .ok_or_else(|| PortalError::SessionExpired.into())
}

async fn read_dataset(
    repository: &DatasetRepository<impl DatasetBuilder>,
    access: &DatasetAccess,
    dataset: &str,
    parameters: &Value,
    force_fresh: bool,
) -> crate::snapshots::Result<Value> {
    let key = DatasetKey::new(dataset, parameters.as_object().cloned().unwrap_or_default());
    if repository
        .snapshots
        .get(access.owner(), &key)
        .await?
        .is_none()
        && let Some(legacy) =
            cache::get::<Value>(&snapshot_key(access.owner(), dataset, parameters)).await?
        && let Some(data) = legacy.get("data").filter(|data| !data.is_null())
    {
        let observed = legacy["synced_at"]
            .as_str()
            .and_then(|time| time.parse().ok())
            .unwrap_or_else(|| laravel::now().timestamp());
        let mut snapshot = Snapshot::new(data.clone(), observed, SnapshotSource::CampusPortal);
        snapshot.updated_at = legacy["updated_at"]
            .as_str()
            .and_then(|time| time.parse().ok())
            .unwrap_or(observed);
        repository
            .snapshots
            .put(access.owner(), &key, &snapshot)
            .await?;
    }
    let read = repository.read(access, &key, force_fresh).await?;
    Ok(read.data.unwrap_or_default())
}

fn wants_fresh(request: &Request, body: &Value) -> bool {
    let query = request.uri().query().unwrap_or_default();
    let fresh = url::form_urlencoded::parse(query.as_bytes())
        .find_map(|(key, value)| (key == "fresh").then_some(value));
    if let Some(value) = body.get("fresh") {
        value.as_bool() == Some(true)
            || value.as_i64() == Some(1)
            || value.as_str().is_some_and(fresh_value)
    } else {
        fresh.as_deref().is_some_and(fresh_value)
    }
}

fn fresh_value(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "on" | "yes"
    )
}

fn meeting_number(detail: &Value) -> Option<i64> {
    [
        &detail["materials"]["assignment_topic"],
        &detail["materials"]["main_topic"],
        &detail["conformity_info"]["description"],
        &detail["meeting_info"]["breadcrumb"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find_map(|text| NUMBER.captures(text)?.get(1)?.as_str().parse().ok())
}

fn note_text(notebook: &Notebook, detail: &Value) -> (String, String) {
    let materials = &detail["materials"];
    let topic = clean(materials["main_topic"].as_str().unwrap_or_default());
    let mut title =
        meeting_number(detail).map_or_else(|| "Pertemuan".into(), |n| format!("Pertemuan {n}"));
    if !topic.is_empty() {
        title.push_str(&format!(" · {topic}"));
    }
    let mut lines = vec![title.clone()];
    let code = notebook
        .course_code
        .as_ref()
        .map(|code| format!("({code})"));
    let course = [notebook.course_name.as_deref(), code.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let schedule = &detail["schedule_info"];
    let start = nonblank(&schedule["start_time"]).map(|time| format!("pukul {time}"));
    let schedule = [nonblank(&schedule["date"]), start.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    for (label, value) in [
        ("Mata kuliah", course.as_str()),
        (
            "Dosen",
            nonblank(&detail["lecturer_info"]["name"]).unwrap_or_default(),
        ),
        ("Jadwal", schedule.as_str()),
    ] {
        if !value.is_empty() {
            lines.push(format!("{label}: {value}"));
        }
    }
    let description = nonblank(&materials["main_description"]);
    if !topic.is_empty() || description.is_some() {
        lines.push(format!(
            "\nPokok bahasan: {}",
            if topic.is_empty() { "-" } else { topic }
        ));
        if let Some(description) = description {
            lines.push(format!("Uraian pokok pembahasan:\n{description}"));
        }
    }
    let assignment = nonblank(&materials["assignment_topic"]);
    let due = nonblank(&materials["assignment_instructions"])
        .or_else(|| nonblank(&detail["assignment_info"]["deadline"]));
    let upload = nonblank(&detail["instructions"]["deadline_text"]);
    let file = nonblank(&materials["assignment_material_iframe"]).is_some();
    if assignment.is_some() || due.is_some() || upload.is_some() || file {
        lines.push(format!(
            "\nTugas pertemuan ini: {}",
            assignment.unwrap_or("ada tugas yang harus dikumpulkan")
        ));
        if let Some(due) = due {
            lines.push(format!("Tenggat (due date): {due}"));
        }
        if let Some(upload) = upload.filter(|value| Some(*value) != due) {
            lines.push(format!("Batas waktu unggah: {upload}"));
        }
        if file {
            lines.push("Soal/latihan tersedia sebagai berkas PDF (lihat sumber \"Latihan / tugas\" pertemuan ini).".into());
        }
    }
    if nonblank(&materials["main_material_iframe"]).is_some() {
        lines.push(
            "\nModul materi tersedia sebagai berkas PDF (lihat sumber \"Materi\" pertemuan ini)."
                .into(),
        );
    }
    (title.chars().take(255).collect(), lines.join("\n"))
}

async fn existing_meeting(notebook: &Notebook, id: &str) -> Result<Option<NotebookSource>> {
    notebook
        .meeting_sources()
        .filter(NotebookSource::meeting_id.eq(id))
        .first()
        .await
}

async fn save_meeting(
    notebook: &Notebook,
    existing: Option<NotebookSource>,
    id: &str,
    detail: &Value,
) -> Result<Vec<i64>> {
    let now = laravel::now().timestamp();
    let (title, text) = note_text(notebook, detail);
    let fields = values! {"title":title,"meeting_number":meeting_number(detail),"mime":"text/plain",
    "status":NotebookSource::STATUS_PROCESSING,"updated_at":now};
    let source = if let Some(existing) = existing {
        db::table("notebook_sources")
            .filter(NotebookSource::id.eq(existing.id))
            .update(fields)
            .await?;
        existing.id
    } else {
        library::insert_source(
            notebook.id,
            fields
                .set("kind", NotebookSource::KIND_MEETING)
                .set("meeting_id", id)
                .set("created_at", now),
        )
        .await?
    };
    library::index(
        notebook.id,
        source,
        vec![SourcePage { page: None, text }],
        false,
        None,
    )
    .await?;
    let files = PortalArchivedFile::query()
        .filter(
            PortalArchivedFile::for_owner(&notebook.owner_hash)
                & PortalArchivedFile::meeting_id.eq(id),
        )
        .order_by(PortalArchivedFile::kind.asc())
        .get()
        .await?;
    let mut sources = vec![source];
    for file in files {
        if let Some(id) = ingestion::add_archive(notebook, &file, false).await? {
            sources.push(id);
        }
    }
    sources.extend(attach_rps(notebook).await?);
    db::table("notebooks")
        .filter(Notebook::id.eq(notebook.id))
        .update(values! {"updated_at":now})
        .await?;
    Ok(sources)
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct CourseFile {
    kind: String,
    url: String,
    title: Option<String>,
    meeting_id: Option<String>,
    number: Option<i64>,
}

fn candidates(client: &PortalClient, id: &str, detail: &Value) -> Vec<CourseFile> {
    let m = &detail["materials"];
    let r = &detail["rps_info"];
    let mut seen = HashSet::new();
    [
        ("modul", &m["main_material_iframe"], &m["main_topic"]),
        (
            "latihan",
            &m["assignment_material_iframe"],
            &m["assignment_topic"],
        ),
        ("rps", &r["file_link"], &r["file_text"]),
    ]
    .into_iter()
    .filter_map(|(kind, reference, title)| {
        let url = client
            .guard()
            .campus_file_url(reference.as_str()?)?
            .to_string();
        seen.insert(url.clone()).then(|| CourseFile {
            kind: kind.into(),
            url,
            title: nonblank(title).map(|value| value.chars().take(255).collect()),
            meeting_id: (kind != "rps").then(|| id.into()),
            number: if kind == "rps" {
                None
            } else {
                meeting_number(detail)
            },
        })
    })
    .collect()
}

async fn archive_files(
    config: &PortalConfig,
    connection: &PortalConnection,
    notebook: &Notebook,
    files: Vec<CourseFile>,
) -> Result<()> {
    if !config.archive.enabled
        || !config.archive.files.enabled
        || !notebook.owner_hash.starts_with("student_")
    {
        return Ok(());
    }
    let disk = laravel::storage::disk(&config.archive.files.disk)?;
    let publishing_disk = ArchivedFileStore::new(config.archive.files.clone()).publishing_disk()?;
    let mut seen = HashSet::new();
    for file in files {
        if !seen.insert(file.url.clone()) {
            continue;
        }
        let known = PortalArchivedFile::query().filter(
            PortalArchivedFile::for_owner(&notebook.owner_hash)
                & PortalArchivedFile::source_url.eq(file.url.as_str()),
        );
        let result = async {
            if let Some(found) = known.clone().first().await?
                && disk.exists(&blob_path(&found.sha256)?).await? { return Ok(()); }
            let mut response = connection.get_campus_file(&file.url).await?;
            let limit = config.archive.files.max_file_size;
            if response.content_length().is_some_and(|size| size > limit) { return Err(laravel::abort(413)); }
            let mime = response.headers().get("content-type").and_then(|value| value.to_str().ok()).and_then(|value| value.split(';').next())
                .unwrap_or("application/octet-stream").trim().to_owned();
            if mime.to_ascii_lowercase().starts_with("text/html") { return Err(PortalError::InvalidResponse.into()); }
            let filename = response.headers().get("content-disposition").and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').find_map(|part| part.trim().strip_prefix("filename=")))
                .map(|value| value.trim_matches('"')).or_else(|| response.url().path_segments()?.next_back())
                .unwrap_or("berkas.pdf").rsplit(['/','\\']).next().unwrap_or("berkas.pdf").chars().take(255).collect::<String>();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| PortalError::Connection)? {
                if bytes.len() as u64 + chunk.len() as u64 > limit { return Err(laravel::abort(413)); }
                bytes.extend_from_slice(&chunk);
            }
            if bytes.is_empty() { return Err(PortalError::InvalidResponse.into()); }
            let hash = hex::encode(Sha256::digest(&bytes));
            let size = bytes.len() as i64;
            let now = laravel::now().timestamp();
            cache::lock(&format!("portal_archive_blob_{hash}"),60.seconds())?.block(5.seconds()).get(|| async {
                let path = blob_path(&hash)?;
                if !publishing_disk.exists(&path).await? { publishing_disk.put(&path,bytes).await?; }
                db::table("portal_archived_files").upsert(values! {
                    "owner_hash":notebook.owner_hash.as_str(),"source_url":file.url.as_str(),
                    "course_key":notebook.course_key.clone(),"course_name":notebook.course_name.clone(),"meeting_id":file.meeting_id,
                    "meeting_number":file.number,"kind":file.kind,"title":file.title,"filename":filename,"mime":mime.chars().take(127).collect::<String>(),
                    "size":size,"sha256":hash.as_str(),"archived_at":now,"created_at":now,"updated_at":now,
                },["owner_hash","source_url"],["course_key","course_name","meeting_id","meeting_number","kind","title","filename","mime","size","sha256","archived_at","updated_at"]).await?;
                Ok(())
            }).await?;
            if let Some(file) = known.first().await? { ingestion::add_archive(notebook,&file,false).await?; }
            Ok::<_,laravel::Error>(())
        }.await;
        if let Err(error) = result {
            report(error);
        }
    }
    Ok(())
}

#[derive(Queueable)]
struct ArchiveFiles {
    notebook: i64,
    token: String,
    files: Vec<CourseFile>,
}

#[job(name = "notebook.archive-meeting-files", queue = "background", tries = 1, timeout = 300.seconds())]
impl ArchiveFiles {
    async fn handle(self) -> Result<()> {
        let Some(notebook) = Notebook::find(self.notebook).await? else {
            return Ok(());
        };
        let (config, _, manager) = portal()?;
        let connection = connection(&manager, &crypt::decrypt_string(&self.token)?).await?;
        archive_files(&config, &connection, &notebook, self.files).await
    }
}

pub(crate) async fn add_meeting(mut request: Request) -> Response {
    let result = async {
        let body = input(&mut request).await?;
        let mut errors = Vec::new();
        for (key,required,invalid) in [
            ("meeting_id","Pertemuan belum dipilih.","Id pertemuan tidak valid."),
            ("courses_id","Mata kuliah pertemuan ini tidak diketahui.","Id mata kuliah tidak valid."),
        ] {
            match body[key].as_str().map(str::trim) {
                Some(value) if digits(value) && value.len() <= 64 => (),
                Some("") => errors.push((key,required)),
                None if body[key].is_null() => errors.push((key,required)),
                _ => errors.push((key,invalid)),
            }
        }
        if !errors.is_empty() { return Ok(invalid(&errors)); }
        let id = body["meeting_id"].as_str().unwrap_or_default().trim();
        let key = body["courses_id"].as_str().unwrap_or_default().trim();
        let owner = owner(&request).await?;
        let token = super::auth::token(&request)?;
        let (config,client,manager) = portal()?;
        let parameters = json!({"meeting_id":id,"courses_id":key});
        let offline = manager.get_session(&token).await?.is_some_and(|session| session.is_offline);
        let access = DatasetAccess { token: token.clone(), owner: owner.clone(), offline };
        let repository = DatasetRepository::new(
            config.clone(), PortalDatasetBuilder::new(config.clone(), client.clone(), manager)
        );
        let detail = match read_dataset(&repository, &access, "meeting_detail", &parameters, wants_fresh(&request, &body)).await {
            Ok(detail) => detail,
            Err(SnapshotError::Offline) => return Ok(EnsurePortalOnline::<super::auth::CampusStatus>::offline_response()),
            Err(SnapshotError::Portal(PortalError::SessionExpired)) => return Ok(status(401,"Sesi kampus sudah berakhir. Silakan masuk lagi.",None)),
            Err(error) => return Err(error.into()),
        };
        if detail["found"] == false {
            return Ok(status(404,"Pertemuan tidak ditemukan. Periksa kembali link yang kamu buka.",None));
        }
        let details = match course_description(&owner,key).await? {
            Some(details) => details,
            None => {
                let name = detail["meeting_info"]["breadcrumb"].as_str().and_then(|text| CLASS_NAME.captures(text))
                    .and_then(|cap| cap.get(1)).map(|name| name.as_str().trim().to_owned()).filter(|name| !name.is_empty());
                json!({"course_name":if name.is_some() { name } else { archived_name(&owner,key).await? }})
            }
        };
        let (notebook,_) = course_notebook(&owner,key,&details).await?;
        let existing = existing_meeting(&notebook,id).await?;
        if existing.is_none() && notebook.sources().count().await? >= library::source_limit(&notebook) as u64 {
            return Ok(status(422,FULL,None));
        }
        let was_added = existing.is_some();
        notebook.dismissals().filter(NotebookDismissal::kind.eq(NotebookDismissal::KIND_MEETING)
            & NotebookDismissal::reference.eq(id)).delete().await?;
        let ids = save_meeting(&notebook,existing,id,&detail).await?;
        let files = candidates(&client,id,&detail);
        let known = if files.is_empty() { 0 } else {
            PortalArchivedFile::query().filter(PortalArchivedFile::for_owner(&owner) &
                PortalArchivedFile::source_url.is_in(files.iter().map(|file| file.url.as_str()).collect::<Vec<_>>())).count().await?
        };
        let queued = (files.len() as u64).saturating_sub(known);
        if config.archive.enabled && config.archive.files.enabled && owner.starts_with("student_") && !files.is_empty()
            && let Err(error) = (ArchiveFiles { notebook:notebook.id,token:crypt::encrypt_string(&token)?,files }).dispatch().await {
            report(error);
        }
        ingestion::read_waiting(&notebook).await?;
        let notebook = Notebook::find(notebook.id).await?.unwrap_or(notebook);
        let sources = notebook.sources().filter(NotebookSource::id.is_in(ids.clone())).get().await?;
        let note = sources.iter().find(|source| source.id == ids[0]).ok_or_else(|| laravel::abort(404))?;
        let rows = ids.iter().filter_map(|id| sources.iter().find(|source| source.id == *id)).map(super::sources::payload).collect::<Vec<_>>();
        Ok(status(201,if was_added { "Catatan pertemuan diperbarui di notebook." } else { "Pertemuan masuk ke notebook." },Some(json!({
            "notebook":notebooks::payload(&notebook).await?,"sources":rows,"meeting":{
                "meeting_id":id,"meeting_number":note.meeting_number,"title":note.title,"queued_files":queued,
            },
        }))))
    }.await;
    finish(result, "Gagal memasukkan pertemuan ke notebook")
}

#[derive(Queueable)]
struct SyncMeetings {
    notebook: i64,
    session: String,
    token: String,
}

#[job(name = "notebook.sync-course-meetings", queue = "background", tries = 1, timeout = 600.seconds(), unique_for = 600.seconds())]
impl SyncMeetings {
    fn unique_id(&self) -> String {
        self.notebook.to_string()
    }

    async fn handle(self) -> Result<()> {
        let Some(mut notebook) = Notebook::find(self.notebook).await? else {
            return Ok(());
        };
        let Some(parameters) = notebook
            .class_params
            .as_ref()
            .filter(|parameters| !parameters["id"].is_null())
        else {
            return Ok(());
        };
        if notebook.kind != Notebook::KIND_COURSE {
            return Ok(());
        }
        let (config, client, manager) = portal()?;
        let token = crypt::decrypt_string(&self.token)?;
        let Ok(connection) = connection(&manager, &token).await else {
            return Ok(());
        };
        let repository = DatasetRepository::new(
            config.clone(),
            PortalDatasetBuilder::new(config.clone(), client.clone(), manager),
        );
        let access = DatasetAccess {
            token: token.clone(),
            owner: notebook.owner_hash.clone(),
            offline: false,
        };
        let detail =
            match read_dataset(&repository, &access, "class_detail", parameters, true).await {
                Ok(detail) => detail,
                Err(error) => {
                    report(error);
                    self.announce(
                        &token,
                        "Pertemuan kelas belum bisa dimasukkan ke notebook. Coba lagi nanti.",
                    )
                    .await;
                    return Ok(());
                }
            };
        if let Some(key) = &notebook.course_key {
            notebook = course_notebook(&notebook.owner_hash,key,&json!({
                "course_name":detail["course_info"]["name"],"course_code":detail["course_info"]["code"],
                "lecturer_name":detail["lecturer_info"]["name"],
            })).await?.0;
        }
        let mut files = Vec::new();
        let mut added = 0;
        let mut full = false;
        for material in detail["course_materials"]
            .as_array()
            .into_iter()
            .flatten()
            .take(
                library::limits()
                    .course_notebooks
                    .max_meetings_per_sync
                    .max(1),
            )
        {
            let Some((id, key)) = meeting_params(material) else {
                continue;
            };
            if notebook
                .dismissals()
                .filter(
                    NotebookDismissal::kind.eq(NotebookDismissal::KIND_MEETING)
                        & NotebookDismissal::reference.eq(id.as_str()),
                )
                .exists()
                .await?
            {
                continue;
            }
            let existing = existing_meeting(&notebook, &id).await?;
            if existing.is_none()
                && notebook.sources().count().await? >= library::source_limit(&notebook) as u64
            {
                full = true;
                break;
            }
            let parameters = json!({"meeting_id":id,"courses_id":key});
            match read_dataset(&repository, &access, "meeting_detail", &parameters, true).await {
                Ok(meeting) if meeting["found"] != false => {
                    if let Err(error) = save_meeting(&notebook, existing, &id, &meeting).await {
                        report(error);
                        continue;
                    }
                    files.extend(candidates(&client, &id, &meeting));
                    added += 1;
                }
                Ok(_) => (),
                Err(SnapshotError::Portal(PortalError::SessionExpired)) => return Ok(()),
                Err(error) => report(error),
            }
            if config.sync.bulk_request_delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(
                    config.sync.bulk_request_delay,
                ))
                .await;
            }
        }
        archive_files(&config, &connection, &notebook, files).await?;
        ingestion::read_waiting(&notebook).await?;
        let mut message = if added > 0 {
            format!(
                "{added} pertemuan masuk ke notebook \"{}\". Berkas materinya dibaca di background.",
                notebook.title
            )
        } else {
            "Belum ada pertemuan yang bisa dimasukkan ke notebook ini.".into()
        };
        if full {
            message.push_str(" Batas jumlah sumber notebook tercapai; hapus sumber yang tidak perlu untuk menambah pertemuan lain.");
        }
        self.announce(&token, &message).await;
        Ok(())
    }
}

impl SyncMeetings {
    async fn announce(&self, token: &str, message: &str) {
        let config = laravel::config();
        let fingerprint = super::auth::fingerprint(
            token,
            config.app.key.as_deref().unwrap_or("campus-observability"),
        );
        let payload = json!({
            "occurred_at":iso(laravel::now().timestamp()),"session_fingerprint":fingerprint,
            "cache_keys":["/api/notebooks",format!("/api/notebooks/{}",self.notebook),format!("/api/notebooks/{}/meetings",self.notebook),"/api/archive","/api/archive/files"],
            "sync_keys":["notebook-show","archive-index","archive-files"],"message":message,"urgency":"info",
        });
        if let Err(error) = laravel::broadcast::private(format!("portal.session.{}", self.session))
            .send_now("portal.data.invalidated", payload)
            .await
        {
            report(error);
        }
    }
}

pub(crate) async fn sync_meetings(request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request,"notebook") else { return Ok(status(404,"Endpoint tidak ditemukan.",None)); };
        let Some(notebook) = owned_notebook(&request,id).await? else { return Ok(status(404,"Notebook tidak ditemukan.",None)); };
        if notebook.kind != Notebook::KIND_COURSE || notebook.class_params.as_ref().is_none_or(|params| params["id"].is_null()) {
            return Ok(status(422,"Kelas notebook ini belum dikenal. Buka halaman Kuliah dulu agar daftar kelas tersimpan.",None));
        }
        let session = PortalSession::of(&request).ok_or_else(|| laravel::abort(401))?;
        let token = crypt::encrypt_string(&super::auth::token(&request)?)?;
        (SyncMeetings { notebook:id,session:session.id(),token }).dispatch().await?;
        Ok(status(202,"Semua pertemuan sedang dimasukkan ke notebook. Kamu akan diberi tahu saat selesai.",
            Some(json!({"status":"queued","notebook_id":id}))))
    }.await;
    finish(result, "Gagal menyinkronkan pertemuan")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[laravel::test(app = crate::testing::create)]
    async fn meeting_read_respects_force_fresh(_app: laravel::Application) -> Result<()> {
        struct Meeting;
        impl DatasetBuilder for Meeting {
            async fn build(
                &self,
                _: &str,
                _: &str,
                key: &DatasetKey,
                _: Option<&Value>,
                force_fresh: bool,
            ) -> crate::snapshots::Result<Value> {
                assert_eq!(key.dataset, "meeting_detail");
                assert!(force_fresh);
                Ok(json!({"found":true,"title":"Updated meeting"}))
            }
        }
        let mut config = PortalConfig::from_env(&laravel::config::Env::default());
        config.sync.force_cooldown = 0;
        config.archive.enabled = false;
        let repository = DatasetRepository::new(config, Meeting);
        let owner = "student_notebook_fresh";
        let access = DatasetAccess {
            token: "notebook-session".into(),
            owner: owner.into(),
            offline: false,
        };
        let parameters = json!({"meeting_id":"80","courses_id":"77"});
        cache::put(
            &snapshot_key(owner, "meeting_detail", &parameters),
            json!({"data":{"title":"Old meeting"},"synced_at":"2020-01-01T00:00:00Z"}),
            60.seconds(),
        )
        .await?;
        assert_eq!(
            read_dataset(&repository, &access, "meeting_detail", &parameters, false).await?["title"],
            "Old meeting"
        );
        assert_eq!(
            read_dataset(&repository, &access, "meeting_detail", &parameters, true).await?["title"],
            "Updated meeting"
        );
        Ok(())
    }

    #[test]
    fn snapshot_keys_match_php() {
        assert_eq!(
            snapshot_key(
                "student_meeting",
                "meeting_detail",
                &json!({"meeting_id":80,"courses_id":"77"}),
            ),
            "portal_snapshot_fbe6c32ae20eaaee69b93ffe562be3b2"
        );
        assert_eq!(
            snapshot_key("student_meeting", "classes", &Value::Null),
            "portal_snapshot_eb8a5a66a3bd2f2855b7ad91e607a41f"
        );
        assert_eq!(
            snapshot_key(
                "student_meeting",
                "class_detail",
                &json!({"zero":0,"enabled":true,"ignored":null,"empty":"","label":"A/é","disabled":false}),
            ),
            "portal_snapshot_2891c39f219650adc087e1a914685cb1"
        );
    }
}

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use laravel::db::{self, values};
use laravel::http::{Request, Response};
use laravel::{Result, cache};
use regex::Regex;
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::models::{Notebook, NotebookSource, PortalArchiveVersion, PortalArchivedFile};

use super::{
    auth::owner, finish, ingestion, input, invalid, iso, library, notebooks, owned_notebook,
    route_id, status,
};

static TOPIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:Pokok\s+Bahasan|Materi|Topik)\s*:\s*").unwrap());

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
            .collect(),
    )
}

fn snapshot_key(owner: &str, dataset: &str, parameters: &Value) -> String {
    format!(
        "notebook:portal-snapshot:{owner}:{dataset}:{}",
        params(parameters)
    )
}

async fn snapshot(owner: &str, dataset: &str, parameters: &Value) -> Result<Option<Value>> {
    cache::get(&snapshot_key(owner, dataset, parameters)).await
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

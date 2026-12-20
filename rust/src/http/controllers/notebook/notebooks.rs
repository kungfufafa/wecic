use std::collections::HashSet;

use laravel::Result;
use laravel::db::{self, values};
use laravel::http::{Request, Response};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Value, json};

use crate::config::notebook::NotebookConfig;
use crate::models::{Notebook, NotebookMessage, NotebookSource, PortalArchivedFile};
use crate::notebook::ai::ConfigurationProblem;

use super::{
    STUDIO_KINDS, STUDIO_LABELS, auth::owner, consent::Processors, courses, finish, ingestion,
    input, integer, invalid, iso, library, messages, owned_notebook, review, route_id,
    settings::OwnerSettings, sources, status,
};

const TABLE: &str = "notebooks";
const PATH_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b':')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(b'!')
    .add(b'$')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b';')
    .add(b'=')
    .add(b'@');

fn string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn class_url(notebook: &Notebook) -> Option<String> {
    let params = notebook.class_params.as_ref()?;
    let id = string(&params["id"])?;
    let lecturer = string(&params["dosen_id"]);
    let course = string(&params["course_id"]).or_else(|| notebook.course_key.clone());
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            [("dosen_id", lecturer), ("course_id", course)]
                .into_iter()
                .filter_map(|(key, value)| {
                    value
                        .filter(|value| !value.is_empty() && value != "0")
                        .map(|value| (key, value))
                }),
        )
        .finish();
    let mut path = format!("/class/{}", utf8_percent_encode(&id, PATH_ENCODE));
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query);
    }
    Some(path)
}

pub(super) async fn payload(notebook: &Notebook) -> Result<Value> {
    Ok(json!({
        "id": notebook.id, "title": notebook.title, "kind": notebook.kind,
        "course_key": notebook.course_key, "course_name": notebook.course_name,
        "course_code": notebook.course_code, "lecturer_name": notebook.lecturer_name,
        "class_url": class_url(notebook),
        "sources_count": notebook.sources().count().await?,
        "meetings_count": notebook.meeting_sources().count().await?,
        "messages_count": notebook.messages().count().await?,
        "created_at": notebook.created_at.map(iso), "updated_at": notebook.updated_at.map(iso),
    }))
}

pub(super) fn budget_key(owner: &str) -> String {
    format!("notebook-ai:{owner}:{}", library::today())
}

pub(super) async fn budget(owner: &str) -> Result<Value> {
    let limit = library::limits().limits.daily_requests.max(1);
    let used = laravel::cache::get::<u32>(&budget_key(owner))
        .await?
        .unwrap_or(0)
        .min(limit);
    Ok(json!({"limit":limit,"used":used,"remaining":limit - used}))
}

pub(super) async fn ai_metadata(owner: &str) -> Result<Value> {
    let settings = OwnerSettings::load(owner).await?;
    let providers = settings.providers().ok();
    let processors = providers
        .as_ref()
        .map(Processors::from_providers)
        .unwrap_or_else(Processors::unknown);
    let driver = providers.as_ref().map(|providers| providers.chat());
    let ai_status = match driver {
        _ if !library::limits().enabled => "disabled",
        Some(driver) if driver.is_configured() => match driver.misconfiguration().await {
            Some(ConfigurationProblem::Key) => "invalid_key",
            Some(ConfigurationProblem::Model) => "model_misconfigured",
            None => "ok",
        },
        _ => "missing_key",
    };
    Ok(json!({
        "ai_available":ai_status == "ok","ai_status":ai_status,
        "ai_provider":{"driver":driver.map(|driver| driver.provider().name()),"label":processors.label,
            "free_tier":processors.free_tier,"consent_key":processors.key,"processors":processors.processors},
        "ai_consent":processors.state(owner).await?,
        "studio_kinds":STUDIO_KINDS.into_iter().zip(STUDIO_LABELS).collect::<std::collections::BTreeMap<_,_>>(),
    }))
}

pub(crate) async fn index(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        if let Err(error) = courses::provision(&owner).await {
            laravel::report(error);
        }
        let notebooks = Notebook::query()
            .filter(Notebook::for_owner(&owner))
            .order_by(Notebook::updated_at.desc())
            .get()
            .await?;
        let mut rows = Vec::with_capacity(notebooks.len());
        for notebook in &notebooks {
            rows.push(payload(notebook).await?);
        }
        let mut data = ai_metadata(&owner).await?;
        data["notebooks"] = json!(rows);
        data["course_notebooks"] = json!(courses::enabled());
        data["review_due"] = json!(
            review::counts(&owner, laravel::now().timestamp())
                .await?
                .due
        );
        Ok(status(200, "Notebooks retrieved", Some(data)))
    }
    .await;
    finish(result, "Gagal memuat notebook")
}

pub(crate) async fn store(mut request: Request) -> Response {
    let result = async {
        let body = input(&mut request).await?;
        let mut errors = Vec::new();
        let title = title(&body,true,&mut errors);
        let course = match body.get("course_key") {
            None | Some(Value::Null) => None,
            Some(Value::String(key)) if key.trim().chars().count() <= 64 => Some(key.trim()).filter(|key| !key.is_empty()),
            _ => { errors.push(("course_key".into(),"Mata kuliah tidak valid.")); None }
        };
        if !errors.is_empty() { return Ok(invalid(&errors)); }
        let owner = owner(&request).await?;
        if Notebook::query().filter(Notebook::for_owner(&owner)).count().await? >= library::limits().limits.max_notebooks as u64 {
            return Ok(status(422,"Jumlah notebook sudah mencapai batas. Hapus notebook lama dulu.",None));
        }
        let files = if let Some(key) = course {
            PortalArchivedFile::query().filter(PortalArchivedFile::for_owner(&owner) & PortalArchivedFile::course_key.eq(key))
                .order_by(PortalArchivedFile::meeting_number.asc()).get().await?
        } else { Vec::new() };
        let now = laravel::now().timestamp();
        let id = db::table(TABLE).insert_get_id(values! {
            "owner_hash":owner,"kind":Notebook::KIND_CUSTOM,"title":title.unwrap_or_default(),
            "course_key":course.filter(|_| !files.is_empty()),
            "course_name":files.iter().filter_map(|file| file.course_name.as_deref()).find(|name| !name.is_empty()),
            "created_at":now,"updated_at":now,
        },"id").await?;
        let notebook = Notebook::find(id).await?.ok_or_else(|| laravel::abort(404))?;
        let limit = library::source_limit(&notebook);
        for file in files.iter().take(limit) { ingestion::add_archive(&notebook,file,true).await?; }
        if !files.is_empty() { ingestion::advance(&notebook).await?; }
        let message = if files.len() > limit {
            format!("Notebook dibuat dengan {limit} dari {} berkas materi (batas {limit} sumber per notebook).",files.len())
        } else { "Notebook dibuat.".into() };
        Ok(status(201,message,Some(json!({"notebook":payload(&notebook).await?}))))
    }.await;
    finish(result, "Gagal membuat notebook")
}

pub(crate) async fn show(request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request, "notebook") else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let Some(notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        ingestion::read_waiting(&notebook).await?;
        let mut source_rows = notebook.sources().get().await?;
        source_rows.sort_by_key(|source| {
            (
                source.meeting_number.is_none(),
                source.meeting_number,
                source.id,
            )
        });
        let latest = notebook
            .messages()
            .order_by(NotebookMessage::id.desc())
            .limit(200)
            .get()
            .await?;
        let from = latest.last().map(|message| message.id);
        let mut kept = notebook.messages().filter(
            NotebookMessage::pinned.eq(true) | NotebookMessage::kind.ne(NotebookMessage::KIND_CHAT),
        );
        if let Some(from) = from {
            kept = kept.filter(NotebookMessage::id.lt(from));
        }
        let mut messages = kept.get().await?;
        messages.extend(latest);
        messages.sort_by_key(|message| message.id);
        let mut data = ai_metadata(&notebook.owner_hash).await?;
        data["notebook"] = payload(&notebook).await?;
        data["sources"] = json!(source_rows.iter().map(sources::payload).collect::<Vec<_>>());
        data["suggestions"] = json!(suggestions(&source_rows));
        data["messages"] = json!(messages.iter().map(messages::payload).collect::<Vec<_>>());
        data["chat_from_id"] = json!(from);
        data["meetings"] = if notebook.kind == Notebook::KIND_COURSE {
            courses::meeting_payload(&notebook).await?
        } else {
            Value::Null
        };
        data["archived_courses"] = json!(courses::archived_courses(&notebook.owner_hash).await?);
        data["source_limit"] = json!(library::source_limit(&notebook));
        data["ai_budget"] = budget(&notebook.owner_hash).await?;
        data["context_source_ids"] = json!(context_ids(&notebook).await?);
        Ok(status(200, "Notebook retrieved", Some(data)))
    }
    .await;
    finish(result, "Gagal memuat notebook")
}

fn suggestions(sources: &[NotebookSource]) -> Vec<&str> {
    let questions = sources
        .iter()
        .filter(|source| source.status == NotebookSource::STATUS_READY)
        .map(|source| sources::strings(source.suggested_questions.as_ref()))
        .collect::<Vec<_>>();
    let mut selected = Vec::new();
    for round in 0..questions.iter().map(Vec::len).max().unwrap_or_default() {
        for list in &questions {
            if let Some(&value) = list.get(round)
                && !selected.contains(&value)
            {
                selected.push(value);
                if selected.len() == 4 {
                    return selected;
                }
            }
        }
    }
    if selected.is_empty() {
        return vec![
            "Ringkas inti materi ini dalam 5 poin.",
            "Konsep apa yang paling penting untuk ujian?",
            "Jelaskan bagian tersulit dengan contoh sederhana.",
            "Tugas apa saja yang ada di pertemuan-pertemuan ini dan kapan tenggatnya?",
        ];
    }
    selected
}

async fn context_ids(notebook: &Notebook) -> Result<Option<Vec<i64>>> {
    let Some(saved) = notebook
        .context_source_ids
        .as_ref()
        .and_then(Value::as_array)
    else {
        return Ok(None);
    };
    let mut seen = HashSet::new();
    let mut ids = saved
        .iter()
        .filter_map(integer)
        .filter(|id| seen.insert(*id))
        .collect::<Vec<_>>();
    if !ids.is_empty() {
        let existing = notebook
            .sources()
            .filter(NotebookSource::id.is_in(ids.clone()))
            .pluck::<_, i64>(NotebookSource::id)
            .await?
            .into_iter()
            .collect::<HashSet<_>>();
        ids.retain(|id| existing.contains(id));
    }
    Ok(Some(ids))
}

fn title<'a>(
    body: &'a Value,
    required: bool,
    errors: &mut Vec<(String, &'static str)>,
) -> Option<&'a str> {
    let error = match body.get("title") {
        None if !required => return None,
        None | Some(Value::Null) if required => "Beri judul notebook.",
        Some(Value::String(title)) if title.trim().is_empty() && required => "Beri judul notebook.",
        Some(Value::String(title))
            if !title.trim().is_empty() && title.trim().chars().count() <= 120 =>
        {
            return Some(title.trim());
        }
        Some(Value::String(title)) if !title.trim().is_empty() => {
            "Judul notebook maksimal 120 karakter."
        }
        _ => "Judul notebook tidak valid.",
    };
    errors.push(("title".into(), error));
    None
}

fn selection(body: &Value, errors: &mut Vec<(String, &'static str)>) -> Option<Vec<i64>> {
    let value = body.get("context_source_ids")?;
    let items = match value {
        Value::Null => return None,
        Value::Array(items) if items.len() <= 200 => items,
        Value::Array(_) => {
            errors.push((
                "context_source_ids".into(),
                "Terlalu banyak sumber dipilih.",
            ));
            return None;
        }
        _ => {
            errors.push(("context_source_ids".into(), "Pilihan sumber tidak valid."));
            return None;
        }
    };
    let ids = items.iter().map(integer).collect::<Vec<_>>();
    let mut result = Vec::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        let error = match id {
            None => "Id sumber harus berupa angka.",
            Some(id) if *id < 1 => "Id sumber tidak valid.",
            Some(id) if ids.iter().filter(|&&other| other == Some(*id)).count() > 1 => {
                "Id sumber tidak boleh berulang."
            }
            Some(id) => {
                result.push(*id);
                continue;
            }
        };
        errors.push((format!("context_source_ids.{i}"), error));
    }
    Some(result)
}

pub(crate) async fn update(mut request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request, "notebook") else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let body = input(&mut request).await?;
        let has_selection = body.get("context_source_ids").is_some();
        let mut errors = Vec::new();
        let title = title(&body, !has_selection, &mut errors);
        let selection = selection(&body, &mut errors);
        if !errors.is_empty() { return Ok(invalid(&errors)); }
        let Some(mut notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        if let Some(ids) = &selection && !ids.is_empty()
            && notebook.sources().filter(NotebookSource::id.is_in(ids.clone())).count().await? != ids.len() as u64 {
            return Ok(status(422, "Sumber yang dipilih tidak ada di notebook ini.", None));
        }
        let mut changes = values! {};
        let mut dirty = false;
        if let Some(title) = title && title != notebook.title {
            changes = changes.set("title", title);
            notebook.title = title.to_owned();
            dirty = true;
        }
        if has_selection {
            let selection = selection.map(|ids| json!(ids));
            if selection != notebook.context_source_ids {
                changes = changes.set("context_source_ids", selection.clone());
                notebook.context_source_ids = selection;
                dirty = true;
            }
        }
        if dirty {
            let now = laravel::now().timestamp();
            db::table(TABLE).filter(Notebook::id.eq(id)).update(changes.set("updated_at", now)).await?;
            notebook.updated_at = Some(now);
        }
        Ok(status(200, if title.is_some() { "Judul notebook diperbarui." } else { "Pilihan sumber disimpan." }, Some(json!({
            "notebook": payload(&notebook).await?, "context_source_ids": context_ids(&notebook).await?,
        }))))
    }.await;
    finish(result, "Gagal memperbarui notebook")
}

pub(crate) async fn destroy(request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request, "notebook") else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let Some(notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        let disk =
            laravel::storage::disk(&laravel::config().section::<NotebookConfig>().uploads.disk)?;
        let path = format!("notebook-uploads/{id}");
        if disk.directory_exists(&path).await? {
            disk.delete_directory(&path).await?;
        }
        let emptied = notebook.kind == Notebook::KIND_COURSE;
        db::transaction(async |_| {
            if emptied {
                notebook.chunks().delete().await?;
                notebook.sources().delete().await?;
                notebook.messages().delete().await?;
                notebook.review_cards().delete().await?;
                db::table(TABLE)
                    .filter(Notebook::id.eq(id))
                    .update(values! {"updated_at":laravel::now().timestamp()})
                    .await?;
            } else {
                db::table(TABLE)
                    .filter(Notebook::id.eq(id))
                    .delete()
                    .await?;
            }
            Ok::<_, laravel::Error>(())
        })
        .await?;
        Ok(status(
            200,
            if emptied {
                "Isi notebook mata kuliah dikosongkan."
            } else {
                "Notebook dihapus."
            },
            Some(json!({"emptied":emptied})),
        ))
    }
    .await;
    finish(result, "Gagal menghapus notebook")
}

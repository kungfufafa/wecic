use std::collections::HashSet;

use laravel::Result;
use laravel::db::{self, values};
use laravel::http::{Request, Response};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Value, json};

use crate::config::notebook::NotebookConfig;
use crate::models::{Notebook, NotebookSource};

use super::{finish, input, integer, invalid, iso, owned_notebook, route_id, status};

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

async fn payload(notebook: &Notebook) -> Result<Value> {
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

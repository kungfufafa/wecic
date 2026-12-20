use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use laravel::Result;
use laravel::db::{self, values};
use laravel::http::{Request, Response};
use regex::Regex;
use serde_json::{Value, json};

use crate::models::{
    Notebook, NotebookChunk, NotebookDismissal, NotebookMessage, NotebookSource, PortalArchivedFile,
};

use super::{finish, invalid, iso, library, messages, owned_notebook, route_id, status};

static NOTE_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s{0,3}(?:#{1,6}\s+|[-*+]\s+|\d+[.)]\s+|>\s*)|[*_`]+").unwrap());

pub(crate) async fn destroy(request: Request) -> Response {
    let result = async {
        let (Some(id), Some(source_id)) =
            (route_id(&request, "notebook"), route_id(&request, "source"))
        else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let Some(notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        let Some(source) = notebook
            .sources()
            .filter(NotebookSource::id.eq(source_id))
            .first()
            .await?
        else {
            return Ok(status(404, "Sumber tidak ditemukan.", None));
        };
        if notebook.kind == Notebook::KIND_COURSE {
            let dismissal = match source.kind.as_str() {
                NotebookSource::KIND_ARCHIVED_FILE => {
                    let reference = if source.archived_source_url.is_some() {
                        source.archived_source_url.clone()
                    } else if let Some(id) = source.portal_archived_file_id {
                        PortalArchivedFile::find(id)
                            .await?
                            .map(|file| file.source_url)
                    } else {
                        None
                    };
                    reference.map(|reference| (NotebookDismissal::KIND_ARCHIVED_FILE, reference))
                }
                NotebookSource::KIND_MEETING => source
                    .meeting_id
                    .clone()
                    .map(|reference| (NotebookDismissal::KIND_MEETING, reference)),
                _ => None,
            };
            if let Some((kind, reference)) = dismissal.filter(|(_, value)| !value.is_empty()) {
                let now = laravel::now().timestamp();
                db::table("notebook_dismissals")
                    .insert_or_ignore(values! {
                        "notebook_id":id, "kind":kind,
                        "reference":reference.chars().take(512).collect::<String>(),
                        "created_at":now, "updated_at":now,
                    })
                    .await?;
            }
        }
        if let Some(path) = &source.disk_path {
            let disk = laravel::storage::disk(&library::limits().uploads.disk)?;
            if disk.exists(path).await? {
                disk.delete(path).await?;
            }
        }
        notebook
            .sources()
            .filter(NotebookSource::id.eq(source_id))
            .delete()
            .await?;
        Ok(status(200, "Sumber dihapus.", None))
    }
    .await;
    finish(result, "Gagal menghapus sumber")
}

pub(crate) async fn note_to_source(request: Request) -> Response {
    let result = async {
        let (Some(id), Some(message)) = (route_id(&request,"notebook"), route_id(&request,"message")) else {
            return Ok(status(404,"Endpoint tidak ditemukan.",None));
        };
        let Some(notebook) = owned_notebook(&request,id).await? else {
            return Ok(status(404,"Notebook tidak ditemukan.",None));
        };
        let Some(mut note) = notebook.messages().filter(NotebookMessage::id.eq(message)).first().await? else {
            return Ok(status(404,"Pesan tidak ditemukan.",None));
        };
        if note.kind != NotebookMessage::KIND_NOTE {
            return Ok(status(404,"Catatan tidak ditemukan.",None));
        }
        if note.content.trim().is_empty() {
            return Ok(status(422,"Catatan ini masih kosong.",None));
        }
        if let Some(converted) = note.context.as_ref().and_then(|context| super::integer(&context["note_source"]["id"]))
            && notebook.sources().filter(NotebookSource::id.eq(converted)).exists().await? {
            return Ok(status(422,"Catatan ini sudah menjadi sumber. Hapus sumber lamanya dulu bila ingin memakai isi terbarunya.",None));
        }
        if notebook.sources().count().await? >= library::source_limit(&notebook) as u64 {
            return Ok(status(422,"Notebook ini sudah mencapai batas jumlah sumber.",None));
        }
        let title = note.content.split(['\n','\r','\u{000b}','\u{000c}','\u{0085}','\u{2028}','\u{2029}'])
            .map(|line| NOTE_MARKS.replace_all(line,"").trim().to_owned())
            .find(|line| !line.is_empty())
            .map(|mut title| {
                if let Some((i,_)) = title.char_indices().nth(117) {
                    title.truncate(i);
                    title = format!("{}…",title.trim_end());
                }
                title
            }).unwrap_or_else(|| format!("Catatan {}",library::today().strftime("%d-%m-%Y")));
        let source = library::add_text(&notebook,&title,&note.content).await?;
        let now = laravel::now().timestamp();
        let context = note.context.get_or_insert_with(|| json!({}));
        if !context.is_object() { *context = json!({}); }
        context["note_source"] = json!({"id":source.id,"title":source.title,"at":iso(now)});
        db::transaction(async |_| {
            db::table("notebook_messages").filter(NotebookMessage::id.eq(message))
                .update(values! {"context":context.clone(),"updated_at":now}).await?;
            db::table("notebooks").filter(Notebook::id.eq(id))
                .update(values! {"updated_at":now}).await?;
            Ok::<_,laravel::Error>(())
        }).await?;
        Ok(status(201,"Catatan menjadi sumber.",Some(json!({
            "source":payload(&source),"message":messages::payload(&note),
        }))))
    }.await;
    finish(result, "Gagal menjadikan catatan sumber")
}

fn strings(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect()
}

pub(super) fn payload(source: &NotebookSource) -> Value {
    let (started, timeout) = match source.status.as_str() {
        NotebookSource::STATUS_PROCESSING => {
            (source.updated_at, NotebookSource::STALLED_AFTER_SECONDS)
        }
        NotebookSource::STATUS_PENDING => (
            source.queued_at,
            NotebookSource::QUEUED_STALLED_AFTER_SECONDS,
        ),
        _ => (None, 0),
    };
    let stalled = started.is_some_and(|started| {
        started
            .checked_add(Duration::from_secs(timeout as u64))
            .is_ok_and(|deadline| deadline < laravel::now().timestamp())
    });
    json!({
        "id":source.id, "kind":source.kind, "title":source.title, "meeting_id":source.meeting_id,
        "meeting_number":source.meeting_number, "mime":source.mime, "status":source.status,
        "error":source.error, "summary":source.summary, "topics":strings(source.topics.as_ref()),
        "suggested_questions":strings(source.suggested_questions.as_ref()), "char_count":source.char_count,
        "page_count":source.page_count, "truncated":source.truncated, "stalled":stalled,
        "waiting":source.status == NotebookSource::STATUS_PENDING && source.queued_at.is_none(),
        "archived_file_id":source.portal_archived_file_id, "created_at":source.created_at.map(iso),
    })
}

async fn cited_position(
    message: &NotebookMessage,
    number: i64,
    source: &NotebookSource,
) -> Result<Option<i64>> {
    let citation = message
        .citations
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|citations| {
            citations.iter().find(|citation| {
                citation["n"].as_i64() == Some(number)
                    && citation["source_id"].as_i64() == Some(source.id)
            })
        });
    let Some(citation) = citation else {
        return Ok(None);
    };
    if let Some(position) = citation["position"].as_i64() {
        return Ok(Some(position));
    }
    let excerpt = citation["excerpt"].as_str().unwrap_or_default().trim();
    let prefix = excerpt.strip_suffix('…').unwrap_or(excerpt).trim();
    if prefix.is_empty() {
        return Ok(None);
    }
    let mut last_id = 0;
    loop {
        let chunks = source
            .chunks()
            .filter(NotebookChunk::id.gt(last_id))
            .order_by(NotebookChunk::id.asc())
            .limit(200)
            .get()
            .await?;
        if let Some(chunk) = chunks
            .iter()
            .find(|chunk| chunk.content.trim().starts_with(prefix))
        {
            return Ok(Some(chunk.position));
        }
        let Some(last) = chunks.last() else {
            return Ok(None);
        };
        last_id = last.id;
    }
}

struct ChunkQuery {
    around: Option<i64>,
    message: Option<i64>,
    number: Option<i64>,
}

impl ChunkQuery {
    fn parse(request: &Request) -> std::result::Result<Self, Vec<(&'static str, &'static str)>> {
        let query: HashMap<_, _> =
            url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
                .collect();
        let text = |key| {
            query
                .get(key)
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        };
        let mut errors = Vec::new();
        let mut field = |key, min, max, not_integer, bounds| {
            if query.contains_key(format!("{key}[]").as_str()) {
                errors.push((key, not_integer));
                return None;
            }
            let value = text(key)?;
            match value.parse::<i64>() {
                Ok(value) if (min..=max).contains(&value) => Some(value),
                Ok(_) => {
                    errors.push((key, bounds));
                    None
                }
                Err(_) => {
                    errors.push((key, not_integer));
                    None
                }
            }
        };
        let around = field(
            "around",
            0,
            1_000_000,
            "Posisi potongan harus berupa angka.",
            "Posisi potongan tidak valid.",
        );
        let message = field(
            "message",
            1,
            i64::MAX,
            "Id pesan harus berupa angka.",
            "Id pesan tidak valid.",
        );
        let number = field(
            "n",
            1,
            9999,
            "Nomor rujukan harus berupa angka.",
            "Nomor rujukan tidak valid.",
        );
        if text("message").is_none()
            && text("n").is_some()
            && !errors.iter().any(|(key, _)| *key == "message")
        {
            errors.insert(
                usize::from(errors.first().is_some_and(|(key, _)| *key == "around")),
                ("message", "Kirim id pesan bersama nomor rujukannya."),
            );
        }
        if text("n").is_none()
            && text("message").is_some()
            && !errors.iter().any(|(key, _)| *key == "n")
        {
            errors.push(("n", "Kirim nomor rujukan bersama id pesannya."));
        }
        if errors.is_empty() {
            Ok(Self {
                around,
                message,
                number,
            })
        } else {
            Err(errors)
        }
    }
}

pub(crate) async fn chunks(request: Request) -> Response {
    let result = async {
        let (Some(notebook_id), Some(source_id)) = (route_id(&request, "notebook"), route_id(&request, "source")) else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let query = match ChunkQuery::parse(&request) {
            Ok(query) => query,
            Err(errors) => return Ok(invalid(&errors)),
        };
        let Some(notebook) = owned_notebook(&request, notebook_id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        let Some(source) = notebook.sources().filter(NotebookSource::id.eq(source_id)).first().await? else {
            return Ok(status(404, "Sumber tidak ditemukan.", None));
        };
        let mut around = query.around;
        if around.is_none()
            && let (Some(id), Some(number)) = (query.message, query.number)
        {
            let Some(message) = notebook.messages().filter(NotebookMessage::id.eq(id)).first().await? else {
                return Ok(status(404, "Pesan tidak ditemukan.", None));
            };
            around = cited_position(&message, number, &source).await?;
        }
        let cursor = around.unwrap_or(0);
        let before = source.chunks().filter(NotebookChunk::position.lt(cursor))
            .order_by(NotebookChunk::position.desc()).limit(41).get().await?;
        let after = source.chunks().filter(NotebookChunk::position.ge(cursor))
            .order_by(NotebookChunk::position.asc()).limit(41).get().await?;
        let take_before = before.len().min(40_usize.saturating_sub(after.len()).max(15));
        let take_after = after.len().min(40 - take_before);
        let chunks = before.iter().take(take_before).rev().chain(after.iter().take(take_after))
            .map(|chunk| json!({"position":chunk.position, "page":chunk.page, "content":chunk.content}))
            .collect::<Vec<_>>();
        Ok(status(200, "Isi sumber dimuat.", Some(json!({
            "source":payload(&source), "chunks":chunks, "around":around,
            "has_before":before.len() > take_before, "has_after":after.len() > take_after,
        }))))
    }.await;
    finish(result, "Gagal memuat isi sumber")
}

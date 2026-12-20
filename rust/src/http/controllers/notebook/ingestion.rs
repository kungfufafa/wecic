use jiff::ToSpan;
use laravel::db::{self, values};
use laravel::http::UploadedFile;
use laravel::queue::{Queueable, job};
use laravel::{Result, cache, report};
use std::path::Path;

use crate::config::portal::PortalConfig;
use crate::models::{
    Notebook, NotebookChunk, NotebookDismissal, NotebookSource, PortalArchivedFile,
};
use crate::notebook::ai::AiError;
use crate::notebook::documents::{SourceError, SourceReader};

use super::{library, settings::OwnerSettings, sources::stalled};

const TABLE: &str = "notebook_sources";
const WAIT_AI: &str = "Berkas ini perlu dibaca AI, yang sedang tidak bisa dipakai. Berkas ini dibaca otomatis saat notebook dibuka setelah AI aktif lagi.";
const WAIT_READS: &str = "Kuota baca AI untuk berkas yang masuk sendiri hari ini sudah terpakai. Berkas ini dibaca otomatis saat notebook dibuka lagi besok, atau ketuk \"Baca sekarang\".";

fn waiting_files() -> laravel::db::Condition {
    NotebookSource::status.eq(NotebookSource::STATUS_PENDING)
        & NotebookSource::queued_at.is_null()
        & NotebookSource::kind.is_in([
            NotebookSource::KIND_UPLOAD,
            NotebookSource::KIND_ARCHIVED_FILE,
        ])
}

#[derive(Queueable)]
struct ReadSource {
    id: i64,
    automatic: bool,
}

#[job(name = "notebook.ingest-source", tries = 1, timeout = 300.seconds())]
impl ReadSource {
    async fn handle(self) -> Result<()> {
        let Some(source) = NotebookSource::find(self.id).await? else {
            return Ok(());
        };
        let Some(notebook) = Notebook::find(source.notebook_id).await? else {
            return Ok(());
        };
        if source.status != NotebookSource::STATUS_READY {
            db::table(TABLE).filter(NotebookSource::id.eq(self.id))
                .update(values! {"status":NotebookSource::STATUS_PROCESSING,"error":Option::<String>::None,"updated_at":laravel::now().timestamp()}).await?;
            read(
                &notebook,
                &source,
                self.automatic && source.requested_at.is_none(),
            )
            .await?;
        }
        if let Err(error) = advance(&notebook).await {
            report(error);
        }
        Ok(())
    }

    async fn failed(self, _error: &laravel::Error) -> Result<()> {
        let Some(source) = NotebookSource::find(self.id).await? else {
            return Ok(());
        };
        if source.status != NotebookSource::STATUS_READY {
            mark(self.id, false, "Sumber ini berhenti dibaca di tengah jalan. Ketuk \"Baca ulang\" untuk mencoba lagi.").await?;
        }
        if let Some(notebook) = Notebook::find(source.notebook_id).await? {
            advance(&notebook).await?;
        }
        Ok(())
    }
}

pub(super) async fn advance(notebook: &Notebook) -> Result<()> {
    loop {
        let next = cache::lock(
            &format!("notebook-reading-slots:{}", notebook.id),
            10.seconds(),
        )?
        .block(5.seconds())
        .get(|| async {
            if !has_slot(notebook).await? {
                return Ok(None);
            }
            let next = notebook
                .sources()
                .filter(waiting_files() & NotebookSource::requested_at.is_not_null())
                .order_by(NotebookSource::id.asc())
                .first()
                .await?;
            if let Some(source) = &next {
                mark_queued(source.id).await?;
            }
            Ok(next)
        })
        .await?;
        let Some(next) = next else {
            return Ok(());
        };
        dispatch(next.id, false).await?;
    }
}

async fn has_slot(notebook: &Notebook) -> Result<bool> {
    let active = notebook
        .sources()
        .filter(
            NotebookSource::status.eq(NotebookSource::STATUS_PROCESSING)
                | (NotebookSource::status.eq(NotebookSource::STATUS_PENDING)
                    & NotebookSource::queued_at.is_not_null()),
        )
        .get()
        .await?
        .iter()
        .filter(|source| !stalled(source))
        .count();
    Ok(active < library::limits().limits.queued_readings.max(1) as usize)
}

pub(super) async fn read_waiting(notebook: &Notebook) -> Result<()> {
    advance(notebook).await?;
    for source in notebook
        .sources()
        .filter(waiting_files() & NotebookSource::requested_at.is_null())
        .order_by(NotebookSource::id.asc())
        .get()
        .await?
    {
        let claimed = cache::lock(
            &format!("notebook-reading-slots:{}", notebook.id),
            10.seconds(),
        )?
        .block(5.seconds())
        .get(|| async {
            if !has_slot(notebook).await? {
                return Ok(false);
            }
            let now = laravel::now().timestamp();
            Ok(db::table(TABLE)
                .filter(
                    NotebookSource::id.eq(source.id)
                        & waiting_files()
                        & NotebookSource::requested_at.is_null(),
                )
                .update(values! {"queued_at":now,"error":Option::<String>::None,"updated_at":now})
                .await?
                > 0)
        })
        .await?;
        if claimed {
            dispatch(source.id, true).await?;
        }
    }
    Ok(())
}

async fn mark_queued(id: i64) -> Result<()> {
    let now = laravel::now().timestamp();
    db::table(TABLE)
        .filter(NotebookSource::id.eq(id))
        .update(values! {"queued_at":now,"error":Option::<String>::None,"updated_at":now})
        .await?;
    Ok(())
}

async fn dispatch(id: i64, automatic: bool) -> Result<()> {
    let result = (ReadSource { id, automatic }).dispatch().await;
    if let Err(error) = result {
        db::table(TABLE)
            .filter(
                NotebookSource::id.eq(id)
                    & NotebookSource::status.eq(NotebookSource::STATUS_PENDING),
            )
            .update(values! {"queued_at":Option::<laravel::time::Timestamp>::None})
            .await?;
        return Err(error);
    }
    Ok(())
}

pub(super) async fn retry(source: &NotebookSource) -> Result<()> {
    if matches!(
        source.kind.as_str(),
        NotebookSource::KIND_TEXT | NotebookSource::KIND_MEETING
    ) || !(source.status == NotebookSource::STATUS_FAILED
        || stalled(source)
        || source.status == NotebookSource::STATUS_PENDING && source.queued_at.is_none())
    {
        return Ok(());
    }
    let now = laravel::now().timestamp();
    db::table(TABLE).filter(NotebookSource::id.eq(source.id)).update(values! {
        "status":NotebookSource::STATUS_PENDING,"requested_at":source.requested_at.unwrap_or(now),
        "queued_at":now,"error":Option::<String>::None,"updated_at":now,
    }).await?;
    dispatch(source.id, false).await
}

pub(super) async fn existing_archive(
    notebook: &Notebook,
    file: &PortalArchivedFile,
) -> Result<Option<NotebookSource>> {
    notebook
        .sources()
        .filter(
            NotebookSource::portal_archived_file_id.eq(file.id)
                | (NotebookSource::kind.eq(NotebookSource::KIND_ARCHIVED_FILE)
                    & NotebookSource::archived_source_url.eq(file.source_url.as_str())),
        )
        .first()
        .await
}

pub(super) async fn add_archive(
    notebook: &Notebook,
    file: &PortalArchivedFile,
    requested: bool,
) -> Result<Option<i64>> {
    let dismissals = notebook.dismissals().filter(
        NotebookDismissal::kind.eq(NotebookDismissal::KIND_ARCHIVED_FILE)
            & NotebookDismissal::reference.eq(file
                .source_url
                .chars()
                .take(512)
                .collect::<String>()),
    );
    if requested {
        dismissals.delete().await?;
    }
    let now = laravel::now().timestamp();
    if let Some(source) = existing_archive(notebook, file).await? {
        let mut fields = values! {};
        if source.portal_archived_file_id != Some(file.id)
            || source.archived_source_url.as_deref() != Some(file.source_url.as_str())
        {
            fields = fields
                .set("portal_archived_file_id", file.id)
                .set("archived_source_url", file.source_url.as_str());
        } else if !(requested
            && source.status == NotebookSource::STATUS_PENDING
            && source.queued_at.is_none())
        {
            return Ok(Some(source.id));
        }
        if requested
            && source.status == NotebookSource::STATUS_PENDING
            && source.queued_at.is_none()
        {
            fields = fields
                .set("requested_at", source.requested_at.unwrap_or(now))
                .set("error", Option::<String>::None);
        }
        db::table(TABLE)
            .filter(NotebookSource::id.eq(source.id))
            .update(fields.set("updated_at", now))
            .await?;
        return Ok(Some(source.id));
    }
    if (!requested && dismissals.exists().await?)
        || notebook.sources().count().await? >= library::source_limit(notebook) as u64
    {
        return Ok(None);
    }
    let name = file.title.as_deref().unwrap_or(&file.filename);
    let title = match (file.meeting_number, name.is_empty()) {
        (Some(n), false) => format!("Pertemuan {n} · {name}"),
        (Some(n), true) => format!("Pertemuan {n}"),
        _ => name.to_owned(),
    };
    let title = if title.trim().is_empty() {
        &file.filename
    } else {
        title.trim()
    };
    let id = library::insert_source(
        notebook.id,
        values! {
            "kind":NotebookSource::KIND_ARCHIVED_FILE,
            "portal_archived_file_id":file.id,"archived_source_url":file.source_url.as_str(),
            "meeting_id":file.meeting_id.clone(),"meeting_number":file.meeting_number,
            "title":title.chars().take(255).collect::<String>(),"mime":file.mime.as_str(),
            "status":NotebookSource::STATUS_PENDING,"requested_at":requested.then_some(now),
            "created_at":now,"updated_at":now,
        },
    )
    .await?;
    Ok(Some(id))
}

pub(super) async fn add_upload(
    notebook: &Notebook,
    file: &UploadedFile,
    mime: &str,
) -> Result<i64> {
    let path = file
        .store(format!("notebook-uploads/{}", notebook.id))
        .disk(library::limits().uploads.disk)
        .await?;
    let filename = Path::new(file.client_name())
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("Berkas unggahan");
    let now = laravel::now().timestamp();
    library::insert_source(notebook.id, values! {
        "kind":NotebookSource::KIND_UPLOAD,"disk_path":path,
        "title":filename.chars().take(255).collect::<String>(),"mime":mime,
        "status":NotebookSource::STATUS_PENDING,"requested_at":now,"created_at":now,"updated_at":now,
    }).await
}

async fn mark(id: i64, wait: bool, reason: &str) -> Result<()> {
    let mut fields = values! {"error":reason.chars().take(255).collect::<String>(),
    "updated_at":laravel::now().timestamp(),
    "status":if wait { NotebookSource::STATUS_PENDING } else { NotebookSource::STATUS_FAILED }};
    if wait {
        fields = fields.set("queued_at", Option::<laravel::time::Timestamp>::None);
    }
    db::table(TABLE)
        .filter(NotebookSource::id.eq(id))
        .update(fields)
        .await?;
    Ok(())
}

async fn read(notebook: &Notebook, source: &NotebookSource, automatic: bool) -> Result<()> {
    let archive = match source.portal_archived_file_id {
        Some(id) => PortalArchivedFile::find(id).await?,
        None => None,
    };
    if let Some(file) = &archive
        && !file.sha256.is_empty()
        && reuse(source, &file.sha256).await?
    {
        return Ok(());
    }
    let config = library::limits();
    let (disk, path, filename, missing) = if source.kind == NotebookSource::KIND_ARCHIVED_FILE {
        let Some(file) = archive else {
            return mark(source.id, false, "Berkas arsipnya sudah tidak ada.").await;
        };
        let shard: String = file.sha256.chars().take(2).collect();
        let path = format!("portal-archive/{shard}/{}", file.sha256);
        (
            laravel::config()
                .section::<PortalConfig>()
                .archive
                .files
                .disk
                .clone(),
            path,
            file.filename,
            "Berkas arsipnya sudah tidak ada.",
        )
    } else {
        let Some(path) = &source.disk_path else {
            return mark(source.id, false, "Berkas unggahannya sudah tidak ada.").await;
        };
        (
            config.uploads.disk.clone(),
            path.clone(),
            path.clone(),
            "Berkas unggahannya sudah tidak ada.",
        )
    };
    let disk = laravel::storage::disk(&disk)?;
    let body = if disk.exists(&path).await? {
        disk.get(&path).await?
    } else {
        return mark(source.id, false, missing).await;
    };
    let settings = OwnerSettings::load(&notebook.owner_hash).await?;
    let providers = settings.providers()?;
    let reader = SourceReader::new(&config, &providers);
    let mime = source.mime.as_deref().unwrap_or_default();
    if let Some(error) = reader.unreadable(&body, mime, &filename) {
        return mark(source.id, false, &error.to_string()).await;
    }
    let by_model = reader.needs_model(mime, &filename, Some(&body));
    let consent = settings.processors()?.granted(&notebook.owner_hash).await?;
    if by_model && !consent {
        let action = if automatic {
            "berkas ini dibaca otomatis saat notebook dibuka lagi."
        } else {
            "lalu ketuk \"Baca ulang\"."
        };
        let message = format!(
            "Berkas ini perlu dibaca AI ({}). Setujui pengiriman data ke AI di Notebook dulu{} {action}",
            reader.model_label(),
            if automatic { ";" } else { "," }
        );
        return mark(source.id, automatic, &message).await;
    }
    let usable = by_model && reader.model_is_usable().await;
    if by_model && automatic && !usable {
        return mark(source.id, true, WAIT_AI).await;
    }
    let debit = if usable {
        match library::spend_read(&notebook.owner_hash, automatic).await? {
            Some(key) => Some(key),
            None => return mark(
                source.id,
                automatic,
                if automatic {
                    WAIT_READS
                } else {
                    "Kuota baca berkas dengan AI hari ini sudah habis. Ketuk \"Baca ulang\" besok."
                },
            )
            .await,
        }
    } else {
        None
    };
    let read = async {
        if by_model {
            settings.check_endpoint(providers.ingest()).await?;
        }
        reader.read(&body, mime, &filename).await
    }
    .await;
    match read {
        Ok(read) => {
            let chat = providers.chat();
            let summarize = consent
                && chat.is_usable().await
                && (by_model
                    || library::spend_read(&notebook.owner_hash, automatic)
                        .await?
                        .is_some());
            library::index(
                notebook.id,
                source.id,
                read.pages,
                read.truncated,
                summarize.then_some((&settings, chat)),
            )
            .await
        }
        Err(error) => {
            if matches!(
                error,
                SourceError::Ai(AiError::Misconfigured(_) | AiError::NotConfigured(_))
            ) {
                if let Some(key) = debit {
                    cache::decrement(&key, 1).await?;
                }
                if automatic {
                    return mark(source.id, true, WAIT_AI).await;
                }
            }
            mark(source.id, false, &error.to_string()).await
        }
    }
}

async fn reuse(source: &NotebookSource, hash: &str) -> Result<bool> {
    let ids = PortalArchivedFile::query()
        .filter(PortalArchivedFile::sha256.eq(hash))
        .pluck::<_, i64>(PortalArchivedFile::id)
        .await?;
    let Some(other) = NotebookSource::query()
        .filter(
            NotebookSource::kind.eq(NotebookSource::KIND_ARCHIVED_FILE)
                & NotebookSource::status.eq(NotebookSource::STATUS_READY)
                & NotebookSource::portal_archived_file_id.is_in(ids),
        )
        .order_by(NotebookSource::id.desc())
        .first()
        .await?
    else {
        return Ok(false);
    };
    let chunks = other
        .chunks()
        .order_by(NotebookChunk::position.asc())
        .get()
        .await?;
    if chunks.is_empty() {
        return Ok(false);
    }
    db::transaction(async |_| {
        source.chunks().delete().await?;
        for batch in chunks.chunks(100) {
            db::table("notebook_chunks").insert(batch.iter().map(|chunk| values! {
                "notebook_id":source.notebook_id,"notebook_source_id":source.id,"position":chunk.position,
                "page":chunk.page,"content":chunk.content.as_str(),
            }).collect::<Vec<_>>()).await?;
        }
        db::table(TABLE).filter(NotebookSource::id.eq(source.id)).update(values! {
            "status":NotebookSource::STATUS_READY,"error":Option::<String>::None,
            "char_count":other.char_count,"page_count":other.page_count,"truncated":other.truncated,
            "summary":other.summary,"topics":other.topics,"suggested_questions":other.suggested_questions,
            "updated_at":laravel::now().timestamp(),
        }).await?;
        Ok::<_, laravel::Error>(())
    }).await?;
    Ok(true)
}

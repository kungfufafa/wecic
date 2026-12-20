use laravel::Result;
use laravel::db;
use laravel::model::create;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::models::{
    Notebook, NotebookChunk, NotebookDismissal, NotebookMessage, NotebookSource, PortalArchivedFile,
};

use super::owned_notebook;

pub async fn find_notebook(owner_hash: &str, notebook_id: i64) -> Result<Option<Notebook>> {
    owned_notebook(owner_hash, notebook_id).first().await
}

pub async fn find_course_notebook(owner_hash: &str, course_key: &str) -> Result<Option<Notebook>> {
    Notebook::query()
        .filter(Notebook::for_owner(owner_hash) & Notebook::course(course_key))
        .first()
        .await
}

pub struct CourseNotebook {
    pub key: String,
    pub name: Option<String>,
    pub code: Option<String>,
    pub lecturer_name: Option<String>,
    pub class_params: Option<Value>,
}

pub async fn create_notebook(
    owner_hash: &str,
    title: &str,
    course: Option<CourseNotebook>,
) -> Result<Notebook> {
    if let Some(course) = course {
        create!(Notebook {
            owner_hash,
            title,
            kind: Notebook::KIND_COURSE,
            course_key: course.key,
            course_name: course.name,
            course_code: course.code,
            lecturer_name: course.lecturer_name,
            class_params: course.class_params,
        })
        .await
    } else {
        create!(Notebook {
            owner_hash,
            title,
            kind: Notebook::KIND_CUSTOM,
        })
        .await
    }
}

pub struct SourceWrite {
    /// Set to replace an existing source. Metadata and chunks are replaced, not merged.
    pub id: Option<i64>,
    pub kind: String,
    pub archived_file_id: Option<i64>,
    pub archived_source_url: Option<String>,
    pub meeting_id: Option<String>,
    pub meeting_number: Option<i64>,
    pub title: String,
    pub mime: Option<String>,
    pub disk_path: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub summary: Option<String>,
    pub topics: Option<Value>,
    pub suggested_questions: Option<Value>,
    pub char_count: i64,
    pub page_count: Option<i64>,
    pub truncated: bool,
    pub queued_at: Option<Timestamp>,
    pub requested_at: Option<Timestamp>,
    pub chunks: Vec<ChunkWrite>,
}

pub struct ChunkWrite {
    pub page: Option<i64>,
    pub content: String,
}

pub struct MessageWrite {
    pub role: String,
    pub kind: String,
    pub content: String,
    pub citations: Option<Value>,
    pub context: Option<Value>,
    pub pinned: bool,
}

pub struct DismissalWrite {
    pub kind: String,
    pub reference: String,
}

#[derive(Default)]
pub struct ArtifactBatch {
    pub sources: Vec<SourceWrite>,
    pub messages: Vec<MessageWrite>,
    pub dismissals: Vec<DismissalWrite>,
}

pub struct SavedArtifacts {
    pub sources: Vec<NotebookSource>,
    pub messages: Vec<NotebookMessage>,
    pub dismissals: Vec<NotebookDismissal>,
}

pub async fn save_artifacts(
    owner_hash: &str,
    notebook_id: i64,
    batch: ArtifactBatch,
) -> Result<SavedArtifacts> {
    db::transaction(async move |_| {
        let notebook = owned_notebook(owner_hash, notebook_id)
            .lock_for_update()
            .first_or_fail()
            .await?;
        let mut saved = SavedArtifacts {
            sources: Vec::with_capacity(batch.sources.len()),
            messages: Vec::with_capacity(batch.messages.len()),
            dismissals: Vec::with_capacity(batch.dismissals.len()),
        };
        for source in batch.sources {
            saved.sources.push(save_source(&notebook, source).await?);
        }
        for message in batch.messages {
            saved.messages.push(
                create!(NotebookMessage {
                    notebook_id,
                    role: message.role,
                    kind: message.kind,
                    content: message.content,
                    citations: message.citations,
                    context: message.context,
                    pinned: message.pinned,
                })
                .await?,
            );
        }
        for dismissal in batch.dismissals {
            saved.dismissals.push(
                NotebookDismissal::first_or_create(
                    NotebookDismissal::notebook_id.eq(notebook_id)
                        & NotebookDismissal::kind.eq(&dismissal.kind)
                        & NotebookDismissal::reference.eq(&dismissal.reference),
                    create!(NotebookDismissal {
                        notebook_id,
                        kind: dismissal.kind,
                        reference: dismissal.reference,
                    }),
                )
                .await?,
            );
        }
        Ok(saved)
    })
    .await
}

async fn save_source(notebook: &Notebook, source: SourceWrite) -> Result<NotebookSource> {
    let archived_source_url = if let Some(id) = source.archived_file_id {
        let file = PortalArchivedFile::query()
            .filter(
                PortalArchivedFile::for_owner(&notebook.owner_hash) & PortalArchivedFile::id.eq(id),
            )
            .first_or_fail()
            .await?;
        Some(file.source_url)
    } else {
        source.archived_source_url
    };
    let changes = create!(NotebookSource {
        notebook_id: notebook.id,
        kind: source.kind,
        portal_archived_file_id: source.archived_file_id,
        archived_source_url,
        meeting_id: source.meeting_id,
        meeting_number: source.meeting_number,
        title: source.title,
        mime: source.mime,
        disk_path: source.disk_path,
        status: source.status,
        error: source.error,
        summary: source.summary,
        topics: source.topics,
        suggested_questions: source.suggested_questions,
        char_count: source.char_count,
        page_count: source.page_count,
        truncated: source.truncated,
        queued_at: source.queued_at,
        requested_at: source.requested_at,
    });
    let stored = if let Some(id) = source.id {
        let condition = NotebookSource::notebook_id.eq(notebook.id) & NotebookSource::id.eq(id);
        NotebookSource::query()
            .filter(condition.clone())
            .lock_for_update()
            .first_or_fail()
            .await?;
        NotebookSource::update_or_create(condition, changes).await?
    } else {
        changes.await?
    };

    stored.chunks().delete().await?;
    for (position, chunk) in source.chunks.into_iter().enumerate() {
        let position = i64::try_from(position)?;
        create!(NotebookChunk {
            notebook_source_id: stored.id,
            notebook_id: notebook.id,
            position,
            page: chunk.page,
            content: chunk.content,
        })
        .await?;
    }
    Ok(stored)
}

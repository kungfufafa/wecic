use std::collections::HashSet;

use laravel::Result;
use laravel::db::{self, col, values};
use laravel::http::{Request, Response};
use serde_json::{Value, json};

use crate::config::notebook::NotebookConfig;
use crate::models::{Notebook, NotebookMessage};

use super::{boolean, finish, input, integer, invalid, iso, owned_notebook, route_id, status};

const TABLE: &str = "notebook_messages";
const MAX_ITEMS: usize = 30;

fn structured(kind: &str) -> bool {
    matches!(
        kind,
        "quiz" | "flashcards" | "glossary" | "mind_map" | "feedback"
    )
}

pub(super) fn payload(message: &NotebookMessage) -> Value {
    let (content, data) = if structured(&message.kind) {
        (
            "",
            serde_json::from_str(&message.content).unwrap_or_default(),
        )
    } else {
        (message.content.as_str(), Value::Null)
    };
    json!({
        "id": message.id, "role": message.role, "kind": message.kind, "content": content,
        "data": data, "citations": message.citations.as_ref().unwrap_or(&json!([])),
        "context": message.context, "pinned": message.pinned, "created_at": message.created_at.map(iso),
    })
}

async fn response(id: i64, code: u16, text: &str) -> Result<Response> {
    let message = NotebookMessage::find(id)
        .await?
        .ok_or_else(|| laravel::abort(404))?;
    Ok(status(
        code,
        text,
        Some(json!({"message": payload(&message)})),
    ))
}

fn note_content<'a>(body: &'a Value, errors: &mut Vec<(String, &'static str)>) -> Option<&'a str> {
    match &body["content"] {
        Value::Null => None,
        Value::String(content)
            if content.trim().chars().count() <= NotebookMessage::MAX_NOTE_CHARS =>
        {
            let content = content.trim();
            (!content.is_empty()).then_some(content)
        }
        Value::String(_) => {
            errors.push(("content".into(), "Catatan maksimal 10.000 karakter."));
            None
        }
        _ => {
            errors.push(("content".into(), "Isi catatan tidak valid."));
            None
        }
    }
}

pub(crate) async fn store_note(mut request: Request) -> Response {
    let result = async {
        let Some(id) = route_id(&request, "notebook") else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let body = input(&mut request).await?;
        let mut errors = Vec::new();
        let content = note_content(&body, &mut errors);
        let from = integer(&body["from_message_id"]).filter(|id| *id > 0);
        if !body["from_message_id"].is_null() && from.is_none() {
            errors.push(("from_message_id".into(), "Pesan yang disalin tidak valid."));
        }
        if !errors.is_empty() {
            return Ok(invalid(&errors));
        }
        let Some(notebook) = owned_notebook(&request, id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        let limit = laravel::config().section::<NotebookConfig>().limits.max_notes.max(1);
        if notebook.messages().filter(NotebookMessage::kind.eq(NotebookMessage::KIND_NOTE)).count().await? >= limit as u64 {
            return Ok(status(422, "Jumlah catatan di notebook ini sudah mencapai batas. Hapus catatan lama dulu.", None));
        }
        let mut citations = json!([]);
        let mut context = None;
        let copied_text;
        let content = if let Some(source_id) = from {
            let Some(source) = notebook.messages().filter(NotebookMessage::id.eq(source_id)).first().await? else {
                return Ok(status(404, "Pesan tidak ditemukan.", None));
            };
            if source.role != NotebookMessage::ROLE_ASSISTANT || structured(&source.kind) {
                return Ok(status(422, "Hanya jawaban atau hasil studio berteks yang bisa disalin ke catatan.", None));
            }
            citations = source.citations.unwrap_or(citations);
            context = Some(json!({"from_message_id": source_id}));
            copied_text = source.content.chars().take(NotebookMessage::MAX_NOTE_CHARS).collect::<String>();
            content.unwrap_or(&copied_text)
        } else {
            content.unwrap_or_default()
        };
        let now = laravel::now().timestamp();
        let note = db::transaction(async |_| {
            let note = db::table(TABLE).insert_get_id(values! {
                "notebook_id": id, "role": NotebookMessage::ROLE_USER, "kind": NotebookMessage::KIND_NOTE,
                "content": content, "citations": citations, "context": context, "pinned": true,
                "created_at": now, "updated_at": now,
            }, "id").await?;
            db::table("notebooks").filter(Notebook::id.eq(id)).update(values! {"updated_at": now}).await?;
            Ok::<_, laravel::Error>(note)
        }).await?;
        response(note, 201, if from.is_some() { "Disalin ke catatan." } else { "Catatan dibuat." }).await
    }.await;
    finish(result, "Gagal membuat catatan")
}

#[derive(Default)]
struct Practice {
    score: usize,
    total: usize,
    choices: Option<Vec<Option<i64>>>,
    missed: Vec<usize>,
    flagged: Vec<usize>,
}

type Errors = Vec<(String, &'static str)>;

fn list<'a>(
    body: &'a Value,
    field: &str,
    errors: &mut Errors,
    invalid_list: &'static str,
    too_long: &'static str,
) -> Option<&'a [Value]> {
    let value = body.get(field)?;
    let error = match value.as_array() {
        Some(list) if list.len() <= MAX_ITEMS => return Some(list),
        Some(_) => too_long,
        None => invalid_list,
    };
    errors.push((format!("practice.{field}"), error));
    None
}

fn indexes(
    body: &Value,
    field: &str,
    errors: &mut Errors,
    invalid_list: &'static str,
    too_long: &'static str,
) -> Vec<usize> {
    let mut indexes = Vec::new();
    let mut seen = HashSet::new();
    for (i, value) in list(body, field, errors, invalid_list, too_long)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let error = match integer(value) {
            None => "Nomor soal harus berupa angka.",
            Some(n) if n < 0 => "Nomor soal tidak valid.",
            Some(n) if !seen.insert(n) => "Nomor soal tidak boleh berulang.",
            Some(n) => {
                indexes.push(n as usize);
                continue;
            }
        };
        errors.push((format!("practice.{field}.{i}"), error));
    }
    indexes.sort_unstable();
    indexes
}

fn number(
    body: &Value,
    field: &str,
    errors: &mut Errors,
    required: &'static str,
    not_number: &'static str,
    range: &'static str,
) -> Option<usize> {
    let error = match &body[field] {
        Value::Null => required,
        Value::String(text) if text.trim().is_empty() => required,
        value => match integer(value) {
            Some(n) if (0..=MAX_ITEMS as i64).contains(&n) => return Some(n as usize),
            Some(_) => range,
            None => not_number,
        },
    };
    errors.push((format!("practice.{field}"), error));
    None
}

fn practice_input(body: &Value, errors: &mut Errors) -> Option<Practice> {
    let body = body.get("practice")?;
    if body.is_null()
        || body.as_object().is_some_and(|value| value.is_empty())
        || body.as_array().is_some_and(Vec::is_empty)
        || body.as_str().is_some_and(str::is_empty)
    {
        errors.push(("practice".into(), "Hasil latihan tidak boleh kosong."));
        return None;
    }
    if !body.as_object().is_some_and(|value| {
        value.keys().all(|key| {
            matches!(
                key.as_str(),
                "score" | "total" | "missed" | "choices" | "flagged"
            )
        })
    }) {
        errors.push(("practice".into(), "Hasil latihan tidak valid."));
        return None;
    }
    let mut practice = Practice::default();
    if body.get("choices").is_some() {
        practice.choices = list(
            body,
            "choices",
            errors,
            "Pilihan jawaban tidak valid.",
            "Terlalu banyak pilihan jawaban.",
        )
        .map(|choices| {
            choices
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    if value.is_null() {
                        return None;
                    }
                    match integer(value) {
                        Some(n @ 0..=9) => Some(n),
                        n => {
                            let error = if n.is_some() {
                                "Pilihan jawaban tidak valid."
                            } else {
                                "Pilihan jawaban harus berupa angka."
                            };
                            errors.push((format!("practice.choices.{i}"), error));
                            None
                        }
                    }
                })
                .collect()
        });
    } else {
        let start = errors.len();
        let score = number(
            body,
            "score",
            errors,
            "Kirim skor latihan atau pilihan jawabannya.",
            "Skor harus berupa angka.",
            "Skor tidak valid.",
        );
        let after_score = errors.len();
        let total = number(
            body,
            "total",
            errors,
            "Kirim jumlah soal latihan.",
            "Jumlah soal harus berupa angka.",
            "Jumlah soal tidak valid.",
        );
        if let Some(score) = score
            && (total.is_some_and(|total| score > total) || errors.len() > after_score)
        {
            errors.insert(
                start,
                (
                    "practice.score".into(),
                    "Skor tidak boleh melebihi jumlah soal.",
                ),
            );
        }
        practice.score = score.unwrap_or_default();
        practice.total = total.unwrap_or_default();
        practice.missed = indexes(
            body,
            "missed",
            errors,
            "Daftar soal yang salah tidak valid.",
            "Daftar soal yang salah terlalu panjang.",
        );
    }
    practice.flagged = indexes(
        body,
        "flagged",
        errors,
        "Daftar soal yang ditandai tidak valid.",
        "Daftar soal yang ditandai terlalu panjang.",
    );
    Some(practice)
}

fn attempt(
    message: &NotebookMessage,
    practice: Practice,
) -> std::result::Result<Value, &'static str> {
    if message.role != NotebookMessage::ROLE_ASSISTANT
        || !matches!(message.kind.as_str(), "quiz" | "flashcards")
    {
        return Err("Hasil latihan hanya bisa disimpan untuk kuis atau flashcard.");
    }
    let items = serde_json::from_str::<Vec<Value>>(&message.content).unwrap_or_default();
    if practice
        .missed
        .iter()
        .chain(&practice.flagged)
        .any(|&i| i >= items.len())
        || practice
            .choices
            .as_ref()
            .is_some_and(|choices| choices.len() > items.len())
    {
        return Err("Nomor soal tidak ada di latihan ini.");
    }
    if practice.choices.is_none() && practice.total > items.len() {
        return Err("Jumlah soal melebihi isi latihan ini.");
    }
    let now = iso(laravel::now().timestamp());
    match (message.kind.as_str(), practice.choices) {
        ("quiz", Some(choices)) => {
            let (mut score, mut missed) = (0, Vec::new());
            for (i, item) in items.iter().enumerate() {
                if practice.flagged.contains(&i) {
                    continue;
                }
                let answer = integer(&item["answer_index"]);
                if answer.is_some() && choices.get(i).copied().flatten() == answer {
                    score += 1;
                } else {
                    missed.push(i);
                }
            }
            Ok(
                json!({"score":score, "total":items.len()-practice.flagged.len(), "missed":missed,
                "flagged":practice.flagged, "choices":choices, "at":now}),
            )
        }
        ("quiz", None) => Err("Kirim pilihan jawaban untuk kuis."),
        (_, Some(_)) => Err("Pilihan jawaban hanya untuk kuis."),
        (_, None) => {
            let missed = practice
                .missed
                .into_iter()
                .filter(|i| !practice.flagged.contains(i))
                .collect::<Vec<_>>();
            Ok(
                json!({"score":practice.score, "total":practice.total, "missed":missed, "flagged":practice.flagged, "at":now}),
            )
        }
    }
}

pub(crate) async fn update(mut request: Request) -> Response {
    let result = async {
        let (Some(notebook_id), Some(id)) = (route_id(&request, "notebook"), route_id(&request, "message")) else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let body = input(&mut request).await?;
        let mut errors = Vec::new();
        let pinned = body.get("pinned").and_then(boolean);
        let has_content = body.get("content").is_some();
        let has_practice = body.get("practice").is_some();
        if pinned.is_none() {
            if !has_content && !has_practice && (body["pinned"].is_null() || body["pinned"] == "") {
                errors.push(("pinned".into(), "Pilih simpan atau lepas dari catatan."));
            } else if body.get("pinned").is_some() {
                errors.push(("pinned".into(), "Nilai pinned harus true atau false."));
            }
        }
        let content = note_content(&body, &mut errors);
        let practice = practice_input(&body, &mut errors);
        if !errors.is_empty() { return Ok(invalid(&errors)); }
        let Some(notebook) = owned_notebook(&request, notebook_id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        let Some(message) = notebook.messages().filter(NotebookMessage::id.eq(id)).first().await? else {
            return Ok(status(404, "Pesan tidak ditemukan.", None));
        };
        let mut current = message.context.clone();
        let mut next_content = message.content.as_str();
        let pinned_value = pinned.unwrap_or(message.pinned);
        let text = if has_content {
            if message.kind != NotebookMessage::KIND_NOTE {
                return Ok(status(422, "Hanya catatan sendiri yang bisa diubah isinya.", None));
            }
            next_content = content.unwrap_or_default();
            "Catatan disimpan."
        } else {
            if let Some(practice) = practice {
                match attempt(&message, practice) {
                    Ok(attempt) => current.get_or_insert_with(|| json!({}))["practice"] = attempt,
                    Err(error) => return Ok(status(422, error, None)),
                }
            }
            if pinned.is_none() { "Hasil latihan disimpan." } else if pinned_value { "Disimpan ke Catatan." } else { "Dilepas dari Catatan." }
        };
        db::table(TABLE).filter(col("id").eq(id)).update(values! {
            "content": next_content, "context": current, "pinned": pinned_value, "updated_at": laravel::now().timestamp(),
        }).await?;
        response(id, 200, text).await
    }.await;
    finish(result, "Gagal memperbarui catatan")
}

pub(crate) async fn destroy(request: Request) -> Response {
    let result = async {
        let (Some(notebook_id), Some(id)) = (
            route_id(&request, "notebook"),
            route_id(&request, "message"),
        ) else {
            return Ok(status(404, "Endpoint tidak ditemukan.", None));
        };
        let Some(notebook) = owned_notebook(&request, notebook_id).await? else {
            return Ok(status(404, "Notebook tidak ditemukan.", None));
        };
        if notebook
            .messages()
            .filter(NotebookMessage::id.eq(id))
            .delete()
            .await?
            == 0
        {
            return Ok(status(404, "Pesan tidak ditemukan.", None));
        }
        Ok(status(200, "Pesan dihapus.", None))
    }
    .await;
    finish(result, "Gagal menghapus pesan")
}

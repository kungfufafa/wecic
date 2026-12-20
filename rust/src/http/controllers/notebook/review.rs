use std::collections::HashMap;

use chrono::{DateTime, FixedOffset};
use laravel::Result;
use laravel::db::{self, col, values};
use laravel::http::{Request, Response};
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::config::notebook::NotebookConfig;
use crate::models::{Notebook, NotebookMessage, NotebookReviewCard};
use crate::notebook::review::{
    Grade, OutputKind, ReviewCard, ReviewCounts, ReviewDeck, ReviewOutput, ReviewTime, Schedule,
    SchedulingState, preview,
};

use super::{auth::owner, finish, invalid, iso, status};

const TABLE: &str = "notebook_review_cards";

fn deck() -> ReviewDeck {
    ReviewDeck::new(laravel::config().section::<NotebookConfig>())
}

fn review_time(timestamp: Timestamp) -> ReviewTime {
    let nanos = timestamp.as_nanosecond();
    let seconds = nanos.div_euclid(1_000_000_000) as i64;
    let fraction = nanos.rem_euclid(1_000_000_000) as u32;
    DateTime::from_timestamp(seconds, fraction)
        .unwrap()
        .with_timezone(&FixedOffset::east_opt(7 * 3600).unwrap())
}

fn timestamp(time: ReviewTime) -> Timestamp {
    Timestamp::new(time.timestamp(), time.timestamp_subsec_nanos() as i32).unwrap()
}

fn scheduling(row: &NotebookReviewCard) -> SchedulingState {
    SchedulingState {
        interval_days: u32::try_from(row.interval_days).unwrap_or_default(),
        ease: row.ease.to_string().parse().unwrap_or(2.5),
        reps: u32::try_from(row.reps).unwrap_or_default(),
        lapses: u32::try_from(row.lapses).unwrap_or_default(),
    }
}

fn card(row: &NotebookReviewCard) -> ReviewCard {
    ReviewCard {
        id: row.id as u64,
        scheduling: Schedule {
            due_at: review_time(row.due_at),
            state: scheduling(row),
        },
        first_reviewed_at: row.first_reviewed_at.map(review_time),
        last_reviewed_at: row.last_reviewed_at.map(review_time),
        suspended: row.suspended,
    }
}

fn payload(row: &NotebookReviewCard, title: Option<&str>, now: ReviewTime) -> Value {
    json!({
        "id": row.id, "notebook_id": row.notebook_id, "notebook_title": title,
        "notebook_message_id": row.notebook_message_id, "front": row.front, "back": row.back,
        "citations": row.citations.as_ref().unwrap_or(&json!([])), "topic": row.topic,
        "meeting_number": row.meeting_number, "due_at": iso(row.due_at), "interval_days": row.interval_days,
        "ease": scheduling(row).ease, "reps": row.reps, "lapses": row.lapses,
        "last_reviewed_at": row.last_reviewed_at.map(iso), "suspended": row.suspended,
        "is_new": row.first_reviewed_at.is_none(), "next": preview(scheduling(row), now),
    })
}

async fn cards(owner: &str) -> Result<Vec<NotebookReviewCard>> {
    NotebookReviewCard::query()
        .filter(NotebookReviewCard::for_owner(owner))
        .get()
        .await
}

async fn counts(owner: &str, now: Timestamp) -> Result<ReviewCounts> {
    let cards = cards(owner).await?.iter().map(card).collect::<Vec<_>>();
    Ok(deck().queue(&cards, 0, review_time(now)).counts)
}

pub(crate) async fn index(request: Request) -> Response {
    let result = async {
        let query = request.uri().query().unwrap_or_default();
        let limit = url::form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| key == "limit").map(|(_, value)| value).last();
        let limit = match limit.as_deref().map(str::trim).filter(|limit| !limit.is_empty()) {
            None => 50,
            Some(value) => match value.parse::<i64>() {
                Ok(value @ 1..=100) => value as usize,
                Ok(..=0) => return Ok(invalid(&[("limit", "Jumlah kartu paling sedikit 1.")])),
                Ok(_) => return Ok(invalid(&[("limit", "Jumlah kartu paling banyak 100.")])),
                Err(_) => return Ok(invalid(&[("limit", "Jumlah kartu harus berupa angka.")])),
            },
        };
        let owner = owner(&request).await?;
        let now = review_time(laravel::now().timestamp());
        let rows = cards(&owner).await?;
        let by_id: HashMap<_, _> = rows.iter().map(|row| (row.id as u64, row)).collect();
        let cards = rows.iter().map(card).collect::<Vec<_>>();
        let queue = deck().queue(&cards, limit, now);
        let ids = queue.cards.iter().map(|card| by_id[&card.id].notebook_id).collect::<Vec<_>>();
        let titles: HashMap<_, _> = if ids.is_empty() { HashMap::new() } else {
            Notebook::query().filter(Notebook::id.is_in(ids)).get().await?.into_iter()
                .map(|notebook| (notebook.id, notebook.title)).collect()
        };
        let entries = queue.cards.iter().map(|card| {
            let row = by_id[&card.id];
            payload(row, titles.get(&row.notebook_id).map(String::as_str), now)
        }).collect::<Vec<_>>();
        Ok(status(200, "Review queue retrieved", Some(json!({
            "cards": entries, "counts": queue.counts, "next_due_at": queue.next_due_at.map(timestamp).map(iso),
        }))))
    }.await;
    finish(result, "Gagal memuat ulasan")
}

fn id(request: &Request, name: &str) -> Option<i64> {
    let value = request.route(name)?;
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        value.parse().ok()
    } else {
        None
    }
}

fn not_found(message: &str) -> Response {
    status(404, message, None)
}

async fn owned_card(id: i64, owner: &str) -> Result<Option<NotebookReviewCard>> {
    NotebookReviewCard::query()
        .filter(NotebookReviewCard::for_owner(owner) & NotebookReviewCard::id.eq(id))
        .first()
        .await
}

async fn card_response(id: i64, owner: &str, now: Timestamp, message: &str) -> Result<Response> {
    let Some(row) = owned_card(id, owner).await? else {
        return Ok(not_found("Kartu tidak ditemukan."));
    };
    let title = Notebook::find(row.notebook_id).await?.map(|row| row.title);
    Ok(status(
        200,
        message,
        Some(json!({
            "card": payload(&row, title.as_deref(), review_time(now)), "counts": counts(owner, now).await?,
        })),
    ))
}

async fn input(request: &mut Request) -> Result<Value> {
    request.load_input().await?;
    request.parse()
}

pub(crate) async fn grade(mut request: Request) -> Response {
    let result = async {
        let Some(id) = id(&request, "card") else { return Ok(not_found("Endpoint tidak ditemukan.")); };
        let input = input(&mut request).await?;
        let grade = match input["grade"].as_str().map(str::trim) {
            Some("lagi") => Grade::Lagi,
            Some("sulit") => Grade::Sulit,
            Some("bisa") => Grade::Bisa,
            Some("mudah") => Grade::Mudah,
            Some("") => return Ok(invalid(&[("grade", "Pilih seberapa ingat kamu dengan kartu ini.")])),
            Some(_) => return Ok(invalid(&[("grade", "Pilih lagi, sulit, bisa, atau mudah.")])),
            None if input["grade"].is_null() => return Ok(invalid(&[("grade", "Pilih seberapa ingat kamu dengan kartu ini.")])),
            None => return Ok(invalid(&[("grade", "Pilihan tidak valid.")])),
        };
        let owner = owner(&request).await?;
        let Some(row) = owned_card(id, &owner).await? else { return Ok(not_found("Kartu tidak ditemukan.")); };
        if row.suspended {
            return Ok(status(422, "Kartu ini sedang ditahan. Aktifkan lagi dulu untuk mengulasnya.", None));
        }
        let now = laravel::now().timestamp();
        let mut next = card(&row);
        next.grade(grade, review_time(now));
        let state = next.scheduling.state;
        db::table(TABLE).filter(col("id").eq(id)).update(values! {
            "due_at": timestamp(next.scheduling.due_at), "interval_days": i64::from(state.interval_days),
            "ease": state.ease, "reps": i64::from(state.reps), "lapses": i64::from(state.lapses),
            "first_reviewed_at": next.first_reviewed_at.map(timestamp), "last_reviewed_at": now, "updated_at": now,
        }).await?;
        card_response(id, &owner, now, "Ulasan disimpan.").await
    }.await;
    finish(result, "Gagal menyimpan ulasan")
}

fn boolean(value: &Value) -> Option<bool> {
    value.as_bool().or(match (value.as_i64(), value.as_str()) {
        (Some(1), _) | (_, Some("1")) => Some(true),
        (Some(0), _) | (_, Some("0")) => Some(false),
        _ => None,
    })
}

pub(crate) async fn update(mut request: Request) -> Response {
    let result = async {
        let Some(id) = id(&request, "card") else { return Ok(not_found("Endpoint tidak ditemukan.")); };
        let input = input(&mut request).await?;
        let mut errors = Vec::new();
        let front = input["front"].as_str().map(str::trim);
        let back = input["back"].as_str().map(str::trim);
        let suspended = input.get("suspended").and_then(boolean);
        if input.get("back").is_none() && input.get("suspended").is_none() && (input["front"].is_null() || front == Some("")) {
            errors.push(("front", "Kirim isi kartu atau status tahannya."));
        } else if input.get("front").is_some() && front.is_none_or(str::is_empty) {
            errors.push(("front", "Sisi depan tidak valid."));
        } else if front.is_some_and(|front| front.chars().count() > NotebookReviewCard::MAX_SIDE_CHARS) {
            errors.push(("front", "Sisi depan maksimal 2.000 karakter."));
        }
        if input.get("back").is_some() && (input["back"].is_null() || back == Some("")) {
            errors.push(("back", "Sisi belakang tidak boleh kosong."));
        } else if input.get("back").is_some() && back.is_none() {
            errors.push(("back", "Sisi belakang tidak valid."));
        } else if back.is_some_and(|back| back.chars().count() > NotebookReviewCard::MAX_SIDE_CHARS) {
            errors.push(("back", "Sisi belakang maksimal 2.000 karakter."));
        }
        if input.get("suspended").is_some() && suspended.is_none() {
            errors.push(("suspended", "Nilai suspended harus true atau false."));
        }
        if !errors.is_empty() { return Ok(invalid(&errors)); }
        let owner = owner(&request).await?;
        let Some(row) = owned_card(id, &owner).await? else { return Ok(not_found("Kartu tidak ditemukan.")); };
        let now = laravel::now().timestamp();
        let suspended = suspended.unwrap_or(row.suspended);
        db::table(TABLE).filter(col("id").eq(id)).update(values! {
            "front": front.unwrap_or(&row.front), "back": back.unwrap_or(&row.back), "suspended": suspended, "updated_at": now,
        }).await?;
        let message = if front.is_some() || back.is_some() {
            "Kartu disimpan."
        } else if suspended {
            "Kartu ditahan dan tidak muncul di ulasan."
        } else {
            "Kartu kembali ke ulasan."
        };
        card_response(id, &owner, now, message).await
    }.await;
    finish(result, "Gagal memperbarui kartu")
}

pub(crate) async fn resume(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        let now = laravel::now().timestamp();
        let resumed = db::table(TABLE)
            .filter(NotebookReviewCard::for_owner(&owner) & col("suspended").eq(true))
            .update(values! {"suspended": false, "updated_at": now})
            .await?;
        let message = if resumed == 0 {
            "Tidak ada kartu yang ditahan.".to_owned()
        } else {
            format!("{resumed} kartu kembali ke ulasan.")
        };
        Ok(status(
            200,
            message,
            Some(json!({"resumed": resumed, "counts": counts(&owner, now).await?})),
        ))
    }
    .await;
    finish(result, "Gagal mengaktifkan kartu")
}

pub(crate) async fn import(mut request: Request) -> Response {
    let result = async {
        let (Some(notebook), Some(message)) = (id(&request, "notebook"), id(&request, "message")) else {
            return Ok(not_found("Endpoint tidak ditemukan."));
        };
        let input = input(&mut request).await?;
        let only_missed = match input.get("only_missed") {
            Some(value) => match boolean(value) {
                Some(value) => value,
                None => return Ok(invalid(&[("only_missed", "Nilai only_missed harus true atau false.")])),
            },
            None => false,
        };
        let owner = owner(&request).await?;
        let Some(notebook) = Notebook::query().filter(Notebook::for_owner(&owner) & Notebook::id.eq(notebook)).first().await? else {
            return Ok(not_found("Notebook tidak ditemukan."));
        };
        let Some(message) = notebook.messages().filter(NotebookMessage::id.eq(message)).first().await? else {
            return Ok(not_found("Pesan tidak ditemukan."));
        };
        let kind = match (message.role.as_str(), message.kind.as_str()) {
            ("assistant", "flashcards") => OutputKind::Flashcards,
            ("assistant", "quiz") => OutputKind::Quiz,
            _ => return Ok(status(422, "Hanya flashcard dan soal kuis yang bisa disimpan ke ulasan.", None)),
        };
        let output = ReviewOutput {
            kind, content: &message.content, context: message.context.as_ref().unwrap_or(&Value::Null),
            citations: message.citations.as_ref().and_then(Value::as_array).map_or(&[], Vec::as_slice),
        };
        let Some(indexes) = output.importable_indexes(only_missed) else { return Ok(status(422, "Hasil ini tidak berisi kartu.", None)); };
        if indexes.is_empty() { return Ok(status(422, "Belum ada soal yang salah di latihan terakhir. Selesaikan latihannya dulu.", None)); }
        let now = laravel::now().timestamp();
        let deck = deck();
        let notebook_id = notebook.id;
        let message_id = message.id;
        let (imported, skipped, full) = db::transaction(async |_| {
            let saved = NotebookReviewCard::query().filter(NotebookReviewCard::notebook_id.eq(notebook_id)).get().await?;
            let plan = deck.plan_import(&output, &indexes, saved.iter().filter(|card| card.notebook_message_id == Some(message_id))
                .filter_map(|card| card.item_index.and_then(|index| usize::try_from(index).ok())), saved.len(), review_time(now));
            let mut imported = 0_u64;
            for card in plan.cards {
                imported += db::table(TABLE).insert_or_ignore(values! {
                    "notebook_id": notebook_id, "notebook_message_id": message_id, "item_index": card.item_index as i64,
                    "front": card.front, "back": card.back, "citations": json!(card.citations), "topic": card.topic,
                    "meeting_number": card.meeting_number, "due_at": now, "created_at": now, "updated_at": now,
                }).await?;
            }
            Ok::<_, laravel::Error>((imported, plan.skipped, plan.full))
        }).await?;
        if imported == 0 && full {
            return Ok(status(422, format!("Notebook ini sudah punya {} kartu ulasan, batas untuk satu notebook. Kartu yang ditahan ikut dihitung; kartu dari notebook lain masih bisa disimpan.", deck.card_limit()), None));
        }
        let message = if imported == 0 {
            "Semua kartu ini sudah ada di Ulasan harian.".to_owned()
        } else if full {
            format!("{imported} kartu masuk Ulasan harian; sisanya melewati batas kartu notebook ini.")
        } else {
            format!("{imported} kartu masuk Ulasan harian.")
        };
        Ok(status(if imported == 0 {200} else {201}, message, Some(json!({
            "imported": imported, "skipped": skipped, "counts": counts(&owner, now).await?,
        }))))
    }.await;
    finish(result, "Gagal menyimpan ke ulasan")
}

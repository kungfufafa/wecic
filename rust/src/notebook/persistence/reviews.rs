use std::collections::HashMap;
use std::io;

use chrono::{DateTime, FixedOffset};
use laravel::Result;
use laravel::db::{self, Builder};
use laravel::model::create;
use laravel::numeric::Decimal;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::models::{NotebookMessage, NotebookReviewCard};
use crate::notebook::review::{
    Grade, OutputKind, ReviewCard, ReviewCounts, ReviewDeck, ReviewOutput, ReviewTime, Schedule,
    SchedulingState, schedule,
};

use super::owned_notebook;

fn owned_cards(owner_hash: &str) -> Builder<NotebookReviewCard> {
    NotebookReviewCard::query().filter(NotebookReviewCard::for_owner(owner_hash))
}

pub async fn due_cards(owner_hash: &str, now: Timestamp) -> Result<Vec<NotebookReviewCard>> {
    let mut cards = owned_cards(owner_hash)
        .filter(NotebookReviewCard::due(now))
        .get()
        .await?;
    cards.sort_unstable_by_key(|card| (card.due_at, card.id));
    Ok(cards)
}

pub struct ReviewSession {
    pub cards: Vec<NotebookReviewCard>,
    pub counts: ReviewCounts,
    pub next_due_at: Option<ReviewTime>,
}

pub async fn review_session(
    owner_hash: &str,
    deck: &ReviewDeck,
    limit: usize,
    now: ReviewTime,
) -> Result<ReviewSession> {
    let mut models = HashMap::new();
    let mut cards = Vec::new();
    for model in owned_cards(owner_hash).get().await? {
        let id = u64::try_from(model.id)?;
        cards.push(ReviewCard {
            id,
            scheduling: Schedule {
                due_at: review_time(model.due_at, now.offset())?,
                state: scheduling_state(&model)?,
            },
            first_reviewed_at: model
                .first_reviewed_at
                .map(|timestamp| review_time(timestamp, now.offset()))
                .transpose()?,
            last_reviewed_at: model
                .last_reviewed_at
                .map(|timestamp| review_time(timestamp, now.offset()))
                .transpose()?,
            suspended: model.suspended,
        });
        models.insert(id, model);
    }
    let queue = deck.queue(&cards, limit, now);
    Ok(ReviewSession {
        cards: queue
            .cards
            .into_iter()
            .map(|card| models.remove(&card.id).unwrap())
            .collect(),
        counts: queue.counts,
        next_due_at: queue.next_due_at,
    })
}

pub async fn grade_card(
    owner_hash: &str,
    id: i64,
    grade: Grade,
    now: ReviewTime,
) -> Result<NotebookReviewCard> {
    db::transaction(async move |_| {
        let mut card = owned_cards(owner_hash)
            .filter(NotebookReviewCard::id.eq(id))
            .lock_for_update()
            .first_or_fail()
            .await?;
        if card.suspended {
            return Err(io::Error::other("cannot grade a suspended review card").into());
        }
        let next = schedule(scheduling_state(&card)?, grade, now);
        let reviewed_at = db_time(now)?;
        let first_reviewed_at = card.first_reviewed_at.unwrap_or(reviewed_at);
        let ease = format!("{:.2}", next.state.ease).parse::<Decimal>()?;
        card.update()
            .due_at(db_time(next.due_at)?)
            .interval_days(i64::from(next.state.interval_days))
            .ease(ease)
            .reps(i64::from(next.state.reps))
            .lapses(i64::from(next.state.lapses))
            .first_reviewed_at(first_reviewed_at)
            .last_reviewed_at(reviewed_at)
            .await?;
        Ok(card)
    })
    .await
}

#[derive(Default)]
pub struct ReviewCardChanges<'a> {
    pub front: Option<&'a str>,
    pub back: Option<&'a str>,
    pub suspended: Option<bool>,
}

pub async fn edit_card(
    owner_hash: &str,
    id: i64,
    changes: ReviewCardChanges<'_>,
) -> Result<NotebookReviewCard> {
    let front = changes.front.map(review_side).transpose()?;
    let back = changes.back.map(review_side).transpose()?;
    let mut card = owned_cards(owner_hash)
        .filter(NotebookReviewCard::id.eq(id))
        .first_or_fail()
        .await?;
    let mut update = card.update();
    if let Some(front) = front {
        update = update.front(front);
    }
    if let Some(back) = back {
        update = update.back(back);
    }
    if let Some(suspended) = changes.suspended {
        update = update.suspended(suspended);
    }
    update.await?;
    Ok(card)
}

pub async fn delete_card(owner_hash: &str, id: i64) -> Result<bool> {
    let deleted = owned_cards(owner_hash)
        .filter(NotebookReviewCard::id.eq(id))
        .delete()
        .await?;
    Ok(deleted != 0)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub imported: usize,
    pub skipped: usize,
    pub full: bool,
}

pub async fn import_cards(
    owner_hash: &str,
    notebook_id: i64,
    message_id: i64,
    deck: &ReviewDeck,
    only_missed: bool,
    now: ReviewTime,
) -> Result<ImportSummary> {
    db::transaction(async move |_| {
        let notebook = owned_notebook(owner_hash, notebook_id)
            .lock_for_update()
            .first_or_fail()
            .await?;
        let message = notebook.messages().find_or_fail(message_id).await?;
        let kind = match (message.role.as_str(), message.kind.as_str()) {
            (NotebookMessage::ROLE_ASSISTANT, "flashcards") => OutputKind::Flashcards,
            (NotebookMessage::ROLE_ASSISTANT, "quiz") => OutputKind::Quiz,
            _ => return Err(io::Error::other("message is not a review output").into()),
        };
        let output = ReviewOutput {
            kind,
            content: &message.content,
            context: message.context.as_ref().unwrap_or(&Value::Null),
            citations: message
                .citations
                .as_ref()
                .and_then(Value::as_array)
                .map_or(&[], Vec::as_slice),
        };
        let Some(indexes) = output
            .importable_indexes(only_missed)
            .filter(|indexes| !indexes.is_empty())
        else {
            return Ok(ImportSummary::default());
        };
        let saved = notebook
            .review_cards()
            .filter(NotebookReviewCard::notebook_message_id.eq(message_id))
            .get()
            .await?;
        let count = usize::try_from(notebook.review_cards().count().await?)?;
        let saved_indexes = saved
            .iter()
            .filter_map(|card| usize::try_from(card.item_index?).ok());
        let plan = deck.plan_import(&output, &indexes, saved_indexes, count, now);
        let summary = ImportSummary {
            imported: plan.cards.len(),
            skipped: plan.skipped,
            full: plan.full,
        };
        for card in plan.cards {
            let ease = format!("{:.2}", card.scheduling.state.ease).parse::<Decimal>()?;
            create!(NotebookReviewCard {
                notebook_id,
                notebook_message_id: message_id,
                item_index: i64::try_from(card.item_index)?,
                front: card.front,
                back: card.back,
                citations: Value::Array(card.citations),
                topic: card.topic,
                meeting_number: card.meeting_number,
                due_at: db_time(card.scheduling.due_at)?,
                ease,
            })
            .await?;
        }
        Ok(summary)
    })
    .await
}

fn review_side(text: &str) -> Result<&str> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > NotebookReviewCard::MAX_SIDE_CHARS {
        return Err(io::Error::other("invalid review card side length").into());
    }
    Ok(trimmed)
}

fn scheduling_state(card: &NotebookReviewCard) -> Result<SchedulingState> {
    Ok(SchedulingState {
        interval_days: u32::try_from(card.interval_days)?,
        ease: card
            .ease
            .to_f64()
            .ok_or_else(|| io::Error::other("invalid review card ease"))?,
        reps: u32::try_from(card.reps)?,
        lapses: u32::try_from(card.lapses)?,
    })
}

fn db_time(time: ReviewTime) -> Result<Timestamp> {
    let nanos =
        i128::from(time.timestamp()) * 1_000_000_000 + i128::from(time.timestamp_subsec_nanos());
    Ok(Timestamp::from_nanosecond(nanos)?)
}

fn review_time(time: Timestamp, offset: &FixedOffset) -> Result<ReviewTime> {
    let nanos = time.as_nanosecond().rem_euclid(1_000_000_000);
    let seconds = time.as_nanosecond().div_euclid(1_000_000_000);
    let utc = DateTime::from_timestamp(i64::try_from(seconds)?, u32::try_from(nanos)?)
        .ok_or_else(|| io::Error::other("invalid review card timestamp"))?;
    Ok(utc.with_timezone(offset))
}

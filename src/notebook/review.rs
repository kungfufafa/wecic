use std::collections::HashSet;

use chrono::{DateTime, FixedOffset, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::notebook::NotebookConfig;

pub type ReviewTime = DateTime<FixedOffset>;
pub const DEFAULT_EASE: f64 = 2.5;
const MAX_INTERVAL_DAYS: u32 = 365;
const MAX_IMPORT: usize = 50;
const MAX_SIDE_CHARS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grade {
    Lagi,
    Sulit,
    Bisa,
    Mudah,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SchedulingState {
    pub interval_days: u32,
    pub ease: f64,
    pub reps: u32,
    pub lapses: u32,
}

impl Default for SchedulingState {
    fn default() -> Self {
        Self {
            interval_days: 0,
            ease: DEFAULT_EASE,
            reps: 0,
            lapses: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schedule {
    pub due_at: ReviewTime,
    pub state: SchedulingState,
}

pub fn schedule(card: SchedulingState, grade: Grade, now: ReviewTime) -> Schedule {
    let ease = card.ease.max(1.3);
    let elapsed;
    let state = if grade == Grade::Lagi {
        elapsed = TimeDelta::minutes(10);
        SchedulingState {
            ease: rounded_ease(ease - 0.2),
            lapses: card.lapses.saturating_add(u32::from(card.reps > 0)),
            ..SchedulingState::default()
        }
    } else {
        let interval = card.interval_days.min(MAX_INTERVAL_DAYS);
        let days = if card.reps == 0 || interval == 0 {
            if grade == Grade::Mudah { 3 } else { 1 }
        } else {
            let good = (interval + 1).max((f64::from(interval) * ease).round() as u32);
            match grade {
                Grade::Sulit => {
                    good.min((interval + 1).max((f64::from(interval) * 1.2).round() as u32))
                }
                Grade::Bisa => good,
                Grade::Mudah => good
                    .saturating_add(1)
                    .max((f64::from(interval) * ease * 1.3).round() as u32),
                Grade::Lagi => unreachable!(),
            }
        }
        .min(MAX_INTERVAL_DAYS);
        elapsed = TimeDelta::days(i64::from(days));
        SchedulingState {
            interval_days: days,
            ease: rounded_ease(
                ease + match grade {
                    Grade::Sulit => -0.15,
                    Grade::Mudah => 0.15,
                    _ => 0.0,
                },
            ),
            reps: card.reps.saturating_add(1),
            lapses: card.lapses,
        }
    };
    Schedule {
        due_at: now + elapsed,
        state,
    }
}

fn rounded_ease(ease: f64) -> f64 {
    (ease.max(1.3) * 100.0).round() / 100.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewPreview {
    pub lagi: i64,
    pub sulit: i64,
    pub bisa: i64,
    pub mudah: i64,
}

pub fn preview(card: SchedulingState, now: ReviewTime) -> ReviewPreview {
    let minutes = |grade| (schedule(card, grade, now).due_at - now).num_minutes();
    ReviewPreview {
        lagi: minutes(Grade::Lagi),
        sulit: minutes(Grade::Sulit),
        bisa: minutes(Grade::Bisa),
        mudah: minutes(Grade::Mudah),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewCard {
    pub id: u64,
    pub scheduling: Schedule,
    pub first_reviewed_at: Option<ReviewTime>,
    pub last_reviewed_at: Option<ReviewTime>,
    pub suspended: bool,
}

impl ReviewCard {
    pub fn grade(&mut self, grade: Grade, now: ReviewTime) {
        self.scheduling = schedule(self.scheduling.state, grade, now);
        self.first_reviewed_at.get_or_insert(now);
        self.last_reviewed_at = Some(now);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewCounts {
    pub due: usize,
    pub reviews: usize,
    pub new: usize,
    pub new_today: usize,
    pub new_limit: usize,
    pub total: usize,
    pub suspended: usize,
}

#[derive(Debug)]
pub struct ReviewQueue<'a> {
    pub cards: Vec<&'a ReviewCard>,
    pub counts: ReviewCounts,
    pub next_due_at: Option<ReviewTime>,
}

pub struct ReviewDeck {
    new_per_day: usize,
    max_cards: usize,
}

impl ReviewDeck {
    pub fn new(config: &NotebookConfig) -> Self {
        Self {
            new_per_day: config.limits.review_new_per_day,
            max_cards: config.limits.max_review_cards.max(1),
        }
    }

    pub fn card_limit(&self) -> usize {
        self.max_cards
    }

    /// The caller supplies cards from all notebooks owned by the same student.
    pub fn queue<'a>(
        &self,
        owned_cards: &'a [ReviewCard],
        limit: usize,
        now: ReviewTime,
    ) -> ReviewQueue<'a> {
        let today = now.date_naive();
        let mut reviews = Vec::new();
        let mut new = Vec::new();
        let mut new_today = 0;
        let mut suspended = 0;
        let mut next_due_at: Option<ReviewTime> = None;
        for card in owned_cards {
            let first = card.first_reviewed_at;
            if first.is_some_and(|time| time.with_timezone(now.offset()).date_naive() >= today) {
                new_today += 1;
            }
            let due_at = card.scheduling.due_at;
            if card.suspended {
                suspended += 1;
            } else if due_at > now {
                next_due_at = Some(next_due_at.map_or(due_at, |next| next.min(due_at)));
            } else if first.is_some() {
                reviews.push(card);
            } else {
                new.push(card);
            }
        }
        let allowed_new = new.len().min(self.new_per_day.saturating_sub(new_today));
        let counts = ReviewCounts {
            due: reviews.len() + allowed_new,
            reviews: reviews.len(),
            new: allowed_new,
            new_today,
            new_limit: self.new_per_day,
            total: owned_cards.len(),
            suspended,
        };
        let order = |card: &&ReviewCard| (card.scheduling.due_at, card.id);
        reviews.sort_unstable_by_key(order);
        new.sort_unstable_by_key(order);
        reviews.extend(new.into_iter().take(allowed_new));
        reviews.truncate(limit);
        ReviewQueue {
            cards: reviews,
            counts,
            next_due_at,
        }
    }

    /// Plans inserts for one notebook; storage must enforce deduplication and capacity atomically.
    pub fn plan_import(
        &self,
        output: &ReviewOutput<'_>,
        indexes: &[usize],
        saved_indexes_for_message: impl IntoIterator<Item = usize>,
        notebook_card_count: usize,
        now: ReviewTime,
    ) -> ReviewImport {
        let items = output.items();
        let mut saved: HashSet<_> = saved_indexes_for_message.into_iter().collect();
        let room = self.card_limit().saturating_sub(notebook_card_count);
        let mut plan = ReviewImport {
            cards: Vec::new(),
            skipped: 0,
            full: false,
        };
        for &index in indexes {
            let Some(card) = items
                .get(index)
                .filter(|_| !saved.contains(&index))
                .and_then(|item| output.card(index, item, now))
            else {
                plan.skipped += 1;
                continue;
            };
            if plan.cards.len() >= room {
                plan.full = true;
                break;
            }
            saved.insert(index);
            plan.cards.push(card);
        }
        plan
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    Flashcards,
    Quiz,
}

pub struct ReviewOutput<'a> {
    pub kind: OutputKind,
    pub content: &'a str,
    pub context: &'a Value,
    pub citations: &'a [Value],
}

impl ReviewOutput<'_> {
    pub fn importable_indexes(&self, only_missed: bool) -> Option<Vec<usize>> {
        let items = self.items();
        if items.is_empty() {
            return None;
        }
        let mut indexes = if self.kind == OutputKind::Quiz || only_missed {
            let mut indexes: Vec<_> = self.context["practice"]["missed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| numeric(value).and_then(|index| usize::try_from(index).ok()))
                .filter(|&index| index < items.len() && !items[index].is_null())
                .collect();
            indexes.sort_unstable();
            indexes.dedup();
            indexes
        } else {
            (0..items.len()).collect()
        };
        indexes.truncate(MAX_IMPORT);
        Some(indexes)
    }

    fn items(&self) -> Vec<Value> {
        serde_json::from_str(self.content).unwrap_or_default()
    }

    fn card(&self, item_index: usize, item: &Value, now: ReviewTime) -> Option<NewReviewCard> {
        let string = |name| item[name].as_str().unwrap_or_default().trim();
        let (front, back) = match self.kind {
            OutputKind::Flashcards => (string("front"), string("back").to_owned()),
            OutputKind::Quiz => {
                let answer = numeric(&item["answer_index"])
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| item["options"][index].as_str())
                    .map(str::trim)
                    .filter(|answer| !answer.is_empty());
                let answer = answer.map(|answer| format!("Jawaban: {answer}"));
                let explanation = string("explanation");
                let back = answer
                    .as_deref()
                    .into_iter()
                    .chain((!explanation.is_empty()).then_some(explanation))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                (string("question"), back)
            }
        };
        if front.is_empty() || back.is_empty() {
            return None;
        }
        let numbers: HashSet<_> = item["citations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(numeric)
            .collect();
        let citations: Vec<_> = self
            .citations
            .iter()
            .filter(|citation| {
                citation["n"]
                    .as_i64()
                    .is_some_and(|number| numbers.contains(&number))
            })
            .cloned()
            .collect();
        let meeting_number = citations.iter().find_map(|citation| {
            let id = numeric(&citation["source_id"])?;
            self.context["sources"]
                .as_array()?
                .iter()
                .filter(|source| numeric(&source["id"]) == Some(id))
                .filter_map(|source| numeric(&source["meeting_number"]))
                .next_back()
        });
        let topic = string("topic");
        Some(NewReviewCard {
            item_index,
            front: front.chars().take(MAX_SIDE_CHARS).collect(),
            back: back.chars().take(MAX_SIDE_CHARS).collect(),
            citations,
            topic: (!topic.is_empty()).then(|| topic.chars().take(120).collect()),
            meeting_number,
            scheduling: Schedule {
                due_at: now,
                state: SchedulingState::default(),
            },
        })
    }
}

fn numeric(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let number = value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())?;
        number.is_finite().then_some(number as i64)
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewReviewCard {
    pub item_index: usize,
    pub front: String,
    pub back: String,
    pub citations: Vec<Value>,
    pub topic: Option<String>,
    pub meeting_number: Option<i64>,
    pub scheduling: Schedule,
}

#[derive(Debug, PartialEq)]
pub struct ReviewImport {
    pub cards: Vec<NewReviewCard>,
    pub skipped: usize,
    pub full: bool,
}

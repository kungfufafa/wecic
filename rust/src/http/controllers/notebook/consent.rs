use laravel::db::{self, col, values};
use laravel::http::{Json, Request, Response};
use laravel::{Result, report};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

use crate::models::NotebookAiConsent;
use crate::notebook::ai::{AiClient, AiProviders};

use super::{auth::owner, finish, invalid, iso, settings::OwnerSettings, status};

const LEGACY_KEY: &str = "gemini:free";
const FREE_MARK: &str = ":free";
const TABLE: &str = "notebook_ai_consents";

pub(super) struct Processors {
    pub label: String,
    pub key: String,
    pub free_tier: bool,
    pub processors: Value,
}

impl Processors {
    pub(super) async fn refusal(&self, owner: &str) -> Result<Option<Response>> {
        if self.granted(owner).await? {
            return Ok(None);
        }
        Ok(Some(Response::new(Json(json!({
            "status":"error",
            "message":format!("Fitur AI Notebook mengirim pertanyaan dan isi sumbermu (teks, PDF, gambar) ke {}. Setujui dulu pengiriman data ini sebelum memakai AI.", self.label),
            "reason":"ai_consent_required",
            "data":{"ai_consent":self.state(owner).await?},
            "meta":{"timestamp":iso(laravel::now().timestamp()),"campus_session_valid":true}
        }))).with_status(403)))
    }

    pub(super) async fn granted(&self, owner: &str) -> Result<bool> {
        Ok(record(owner)
            .await?
            .is_some_and(|row| row.granted_at.is_some() && self.covers(row.provider.as_deref())))
    }

    pub(super) fn from_providers(providers: &AiProviders) -> Self {
        let chat = providers.chat();
        let ingest = providers.ingest();
        let active: Vec<&AiClient> = if chat.provider() == ingest.provider() {
            vec![chat]
        } else {
            vec![chat, ingest]
        };
        Self {
            label: active
                .iter()
                .map(|client| client.label())
                .collect::<Vec<_>>()
                .join(" dan "),
            key: active
                .iter()
                .map(|client| {
                    let suffix = if client.free_tier() { FREE_MARK } else { "" };
                    format!("{}{suffix}", client.recipient())
                })
                .collect::<Vec<_>>()
                .join("+"),
            free_tier: active.iter().any(|client| client.free_tier()),
            processors: json!(
                active
                    .iter()
                    .map(|client| {
                        json!({"label": client.label(), "free_tier": client.free_tier()})
                    })
                    .collect::<Vec<_>>()
            ),
        }
    }

    pub(super) fn unknown() -> Self {
        Self {
            label: "penyedia AI".into(),
            key: "unknown".into(),
            free_tier: true,
            processors: json!([{"label": "penyedia AI", "free_tier": true}]),
        }
    }

    fn covers(&self, key: Option<&str>) -> bool {
        let past = recipients(key.unwrap_or(LEGACY_KEY));
        let current = recipients(&self.key);
        past.keys().eq(current.keys())
            && current
                .iter()
                .all(|(recipient, free)| !free || past[recipient])
    }

    async fn past_labels(&self) -> Result<Vec<String>> {
        let keys = NotebookAiConsent::query()
            .pluck::<_, Option<String>>(NotebookAiConsent::provider)
            .await?;
        let current = recipients(&self.key);
        let mut past = BTreeMap::new();
        for key in keys {
            for recipient in recipients(
                key.as_deref()
                    .filter(|key| !key.is_empty())
                    .unwrap_or(LEGACY_KEY),
            )
            .keys()
            {
                if !current.contains_key(recipient) {
                    past.entry((*recipient).to_owned())
                        .or_insert_with(|| recipient_label(recipient));
                }
            }
        }
        let mut seen = HashSet::new();
        Ok(past
            .into_values()
            .filter(|label| seen.insert(label.clone()))
            .collect())
    }

    pub(super) async fn state(&self, owner: &str) -> Result<Value> {
        let consent = record(owner).await?;
        let granted_at = consent
            .as_ref()
            .filter(|row| self.covers(row.provider.as_deref()))
            .and_then(|row| row.granted_at);
        Ok(json!({
            "granted": granted_at.is_some(),
            "granted_at": granted_at.map(iso),
            "withdrawn_at": consent.and_then(|row| row.withdrawn_at).map(iso),
            "provider": self.label,
            "free_tier": self.free_tier,
            "consent_key": self.key,
            "processors": self.processors,
            "past_processors": self.past_labels().await.unwrap_or_else(|error| {
                report(error);
                Vec::new()
            }),
        }))
    }
}

fn recipients(key: &str) -> BTreeMap<&str, bool> {
    key.split('+')
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(|key| {
            key.strip_suffix(FREE_MARK)
                .map_or((key, false), |name| (name, true))
        })
        .collect()
}

fn recipient_label(recipient: &str) -> String {
    let (driver, host) = recipient
        .split_once('@')
        .map_or((recipient, None), |(driver, host)| (driver, Some(host)));
    let name = match driver {
        "openai" => {
            return match host {
                None | Some("api.openai.com") => "OpenAI".into(),
                Some(host) => format!("layanan AI di {host}"),
            };
        }
        "gemini" => "Google Gemini",
        "anthropic" => "Anthropic Claude",
        _ => return recipient.into(),
    };
    host.map_or_else(|| name.to_owned(), |host| format!("{name} (lewat {host})"))
}

async fn record(owner: &str) -> Result<Option<NotebookAiConsent>> {
    NotebookAiConsent::query()
        .filter(NotebookAiConsent::for_owner(owner))
        .first()
        .await
}

pub(crate) async fn show(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        let processors = OwnerSettings::load(&owner).await?.processors()?;
        let state = processors.state(&owner).await?;
        Ok(status(
            200,
            "AI consent retrieved",
            Some(json!({"consent": state})),
        ))
    }
    .await;
    finish(result, "Gagal memuat persetujuan AI")
}

pub(crate) async fn store(mut request: Request) -> Response {
    let result = async {
        request.load_input().await?;
        let input: Value = request.parse()?;
        let mut fields = Vec::new();
        if !matches!(&input["accept"], Value::Bool(true))
            && input["accept"].as_i64() != Some(1)
            && !matches!(input["accept"].as_str().map(str::trim), Some("yes" | "on" | "1" | "true"))
        {
            fields.push(("accept", "Centang persetujuan dulu sebelum mengaktifkan AI Notebook."));
        }
        let shown = input["consent_key"].as_str().map(str::trim);
        if !input["consent_key"].is_null() && shown.is_none_or(|key| key.chars().count() > 255) {
            fields.push(("consent_key", "Data persetujuan tidak valid. Muat ulang halaman, lalu coba lagi."));
        }
        if !fields.is_empty() {
            return Ok(invalid(&fields));
        }
        let owner = owner(&request).await?;
        let processors = OwnerSettings::load(&owner).await?.processors()?;
        if shown.is_some_and(|key| !key.is_empty() && key != processors.key) {
            return Ok(status(409, format!("Penyedia AI Notebook baru saja berubah. Isi Notebook kini dikirim ke {}; baca lagi persetujuannya, lalu setujui bila kamu bersedia.", processors.label), Some(json!({"consent": processors.state(&owner).await?}))));
        }
        let now = laravel::now().timestamp();
        db::table(TABLE).insert_or_ignore(values! {
            "owner_hash": &owner, "provider": &processors.key,
            "granted_at": now, "created_at": now, "updated_at": now,
        }).await?;
        if let Some(consent) = record(&owner).await?
            && (consent.granted_at.is_none() || !processors.covers(consent.provider.as_deref()))
        {
            db::table(TABLE).filter(col("id").eq(consent.id)).update(values! {
                "provider": &processors.key, "granted_at": now,
                "withdrawn_at": Option::<laravel::time::Timestamp>::None, "updated_at": now,
            }).await?;
        }
        Ok(status(200, format!("AI Notebook aktif. Isi yang kamu kirim ke AI diproses oleh {}.", processors.label), Some(json!({"consent": processors.state(&owner).await?}))))
    }.await;
    finish(result, "Gagal menyimpan persetujuan AI")
}

pub(crate) async fn destroy(request: Request) -> Response {
    let result = async {
        let owner = owner(&request).await?;
        let now = laravel::now().timestamp();
        db::table(TABLE).filter(col("owner_hash").eq(&owner) & col("granted_at").is_not_null()).update(values! {
            "granted_at": Option::<laravel::time::Timestamp>::None, "withdrawn_at": now, "updated_at": now,
        }).await?;
        let processors = OwnerSettings::load(&owner).await?.processors()?;
        Ok(status(200, format!("Persetujuan AI ditarik. Tidak ada lagi isi Notebook yang dikirim ke {}.", processors.label), Some(json!({"consent": processors.state(&owner).await?}))))
    }.await;
    finish(result, "Gagal menarik persetujuan AI")
}

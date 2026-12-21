use laravel::Result;
use laravel::model::create;
use laravel::time::Timestamp;

use crate::models::{NotebookAiConsent, NotebookAiSetting};

#[derive(Default)]
pub struct AiSettings {
    pub provider: Option<String>,
    pub gemini_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub openai_base_url: Option<String>,
    pub openai_model: Option<String>,
}

pub async fn load_settings(owner_hash: &str) -> Result<Option<NotebookAiSetting>> {
    NotebookAiSetting::query()
        .filter(NotebookAiSetting::for_owner(owner_hash))
        .first()
        .await
}

/// Saves a complete settings snapshot. Missing keys are cleared, not kept.
pub async fn save_settings(
    owner_hash: &str,
    settings: AiSettings,
) -> Result<Option<NotebookAiSetting>> {
    let AiSettings {
        provider,
        gemini_api_key,
        anthropic_api_key,
        openai_api_key,
        openai_base_url,
        openai_model,
    } = settings;
    if provider.is_none()
        && gemini_api_key.is_none()
        && anthropic_api_key.is_none()
        && openai_api_key.is_none()
        && openai_base_url.is_none()
        && openai_model.is_none()
    {
        clear_settings(owner_hash).await?;
        return Ok(None);
    }

    NotebookAiSetting::update_or_create(
        NotebookAiSetting::for_owner(owner_hash),
        create!(NotebookAiSetting {
            owner_hash,
            provider,
            gemini_api_key,
            anthropic_api_key,
            openai_api_key,
            openai_base_url,
            openai_model,
        }),
    )
    .await
    .map(Some)
}

pub async fn clear_settings(owner_hash: &str) -> Result<bool> {
    let deleted = NotebookAiSetting::query()
        .filter(NotebookAiSetting::for_owner(owner_hash))
        .delete()
        .await?;
    Ok(deleted != 0)
}

pub async fn load_consent(owner_hash: &str) -> Result<Option<NotebookAiConsent>> {
    NotebookAiConsent::query()
        .filter(NotebookAiConsent::for_owner(owner_hash))
        .first()
        .await
}

pub async fn consent_granted(owner_hash: &str, provider_key: &str) -> Result<bool> {
    Ok(load_consent(owner_hash)
        .await?
        .is_some_and(|consent| covers(&consent, provider_key)))
}

pub async fn grant_consent(
    owner_hash: &str,
    provider_key: &str,
    now: Timestamp,
) -> Result<NotebookAiConsent> {
    let mut consent = NotebookAiConsent::first_or_create(
        NotebookAiConsent::for_owner(owner_hash),
        create!(NotebookAiConsent {
            owner_hash,
            provider: provider_key,
            granted_at: now,
        }),
    )
    .await?;
    if !covers(&consent, provider_key) {
        consent
            .update()
            .provider(provider_key)
            .granted_at(now)
            .withdrawn_at(None::<Timestamp>)
            .await?;
    }
    Ok(consent)
}

pub async fn withdraw_consent(owner_hash: &str, now: Timestamp) -> Result<bool> {
    let count = NotebookAiConsent::query()
        .filter(
            NotebookAiConsent::for_owner(owner_hash) & NotebookAiConsent::granted_at.is_not_null(),
        )
        .update()
        .granted_at(None::<Timestamp>)
        .withdrawn_at(now)
        .await?;
    Ok(count != 0)
}

fn covers(consent: &NotebookAiConsent, current: &str) -> bool {
    fn recipients(key: &str) -> Vec<(&str, bool)> {
        let mut recipients = Vec::new();
        for part in key
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let (recipient, free) = part
                .strip_suffix(":free")
                .map_or((part, false), |recipient| (recipient, true));
            if let Some((_, previous)) = recipients.iter_mut().find(|(name, _)| *name == recipient)
            {
                *previous = free;
            } else {
                recipients.push((recipient, free));
            }
        }
        recipients
    }

    if consent.granted_at.is_none() || consent.withdrawn_at.is_some() {
        return false;
    }
    let given = recipients(consent.provider.as_deref().unwrap_or("gemini:free"));
    let current = recipients(current);
    !current.is_empty()
        && given.len() == current.len()
        && given
            .iter()
            .zip(current)
            .all(|((given, was_free), (current, free))| *given == current && (!free || *was_free))
}

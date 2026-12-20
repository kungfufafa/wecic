use std::time::Duration;

use jiff::ToSpan;
use laravel::{cache, db, time::Dates};
use serde_json::{Value, json};

use crate::{
    config::portal::PortalConfig,
    models::PortalOfflineAccount,
    portal::{PortalClient, PortalError, PortalSessionManager},
};

use super::{
    ArchivedFileStore, DatasetAccess, DatasetBuilder, DatasetKey, DatasetRepository, OfflineAccess,
    Result, SnapshotError, builder::meeting_key, entries, is_crawl,
};

type Account = PortalOfflineAccount;

pub struct BackgroundSync<'a, B> {
    config: PortalConfig,
    client: PortalClient,
    sessions: PortalSessionManager,
    offline: OfflineAccess,
    repository: &'a DatasetRepository<B>,
    files: ArchivedFileStore,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BackgroundSyncOutcome {
    pub status: &'static str,
    pub error: Option<String>,
}

impl<'a, B: DatasetBuilder> BackgroundSync<'a, B> {
    pub fn new(
        config: PortalConfig,
        client: PortalClient,
        sessions: PortalSessionManager,
        offline: OfflineAccess,
        repository: &'a DatasetRepository<B>,
    ) -> Self {
        let files = ArchivedFileStore::new(config.archive.files.clone());
        Self {
            config,
            client,
            sessions,
            offline,
            repository,
            files,
        }
    }

    pub fn enabled(&self) -> bool {
        self.offline.background_configured()
    }

    pub async fn due_accounts(&self, limit: Option<usize>) -> Result<Vec<Account>> {
        if !self.enabled() {
            return Ok(Vec::new());
        }
        let cutoff = laravel::now()
            .minus(interval(self.config.background_sync.interval).minutes())
            .timestamp();
        let query = Account::query()
            .filter(Account::with_usable_credentials(i64::from(
                self.config.background_sync.credential_days,
            )))
            .filter(db::any([
                Account::last_background_sync_at.is_null(),
                Account::last_background_sync_at.le(cutoff),
            ]))
            .oldest(Account::last_background_sync_at)
            .oldest(Account::id)
            .limit(limit.unwrap_or(self.config.background_sync.batch_size) as u64);
        Ok(query.get().await?)
    }

    pub async fn sync_account(&self, id: i64) -> Result<BackgroundSyncOutcome> {
        if !self.enabled() {
            return Ok(outcome(Account::SYNC_FAILED, "background sync disabled"));
        }
        let lock = cache::lock(
            &format!("rust_portal_archive_sync_{id}"),
            Duration::from_secs(self.config.sync.lock_ttl.max(900)),
        )?;
        if !lock.acquire().await? {
            return Err(SnapshotError::Busy);
        }
        let result = self.sync_locked(id).await;
        let released = lock.release().await;
        let result = result?;
        released?;
        Ok(result)
    }

    async fn sync_locked(&self, id: i64) -> Result<BackgroundSyncOutcome> {
        let Some(mut account) =
            Self::usable_account(id, self.config.background_sync.credential_days).await?
        else {
            return Ok(outcome(Account::SYNC_FAILED, "no usable credentials"));
        };
        let credentials = account
            .credentials
            .as_ref()
            .map(|value| (**value).clone())
            .unwrap_or(Value::Null);
        let (Some(username), Some(password)) = (
            credentials["username"].as_str(),
            credentials["password"].as_str(),
        ) else {
            return self
                .finish(
                    id,
                    outcome(Account::SYNC_FAILED, "incomplete stored credentials"),
                )
                .await;
        };
        if username.is_empty()
            || password.is_empty()
            || self.offline.owner_for_username(username) != account.owner_hash
        {
            return self
                .finish(
                    id,
                    outcome(Account::SYNC_FAILED, "invalid stored credentials"),
                )
                .await;
        }
        account
            .update()
            .last_background_sync_at(laravel::now().timestamp())
            .last_background_sync_status("running")
            .last_background_sync_error(None::<String>)
            .await?;
        if let Some(access) = self.offline.active_online(&account.owner_hash).await? {
            match self.sync_datasets(&access, &account).await {
                Err(SnapshotError::Portal(PortalError::SessionExpired)) => {}
                result => return self.finish(id, from_result(result)).await,
            }
        }
        let (token, session) = match self
            .sessions
            .create_session(username, password, false)
            .await
        {
            Ok(session) => session,
            Err(PortalError::CredentialsRefused) => {
                let mut current = Account::query()
                    .filter(Account::id.eq(id))
                    .first()
                    .await?
                    .ok_or(SnapshotError::Offline)?;
                if current.last_online_login_at == account.last_online_login_at
                    && current
                        .credentials
                        .as_ref()
                        .is_some_and(|value| **value == credentials)
                {
                    current
                        .update()
                        .credentials(None::<Value>)
                        .credentials_rejected_at(laravel::now().timestamp())
                        .password_hash("")
                        .await?;
                    return self
                        .finish(
                            id,
                            outcome(Account::SYNC_REJECTED, "portal refused stored credentials"),
                        )
                        .await;
                }
                return self
                    .finish(
                        id,
                        outcome(
                            Account::SYNC_FAILED,
                            "stored credentials changed during sync",
                        ),
                    )
                    .await;
            }
            Err(
                PortalError::Connection
                | PortalError::LoginUnconfirmed
                | PortalError::InvalidResponse,
            ) => {
                return self
                    .finish(
                        id,
                        outcome(Account::SYNC_UNREACHABLE, "portal login unavailable"),
                    )
                    .await;
            }
            Err(error) => {
                return self
                    .finish(id, outcome(Account::SYNC_FAILED, error.to_string()))
                    .await;
            }
        };
        let result = async {
            let Some(mut current) =
                Self::usable_account(id, self.config.background_sync.credential_days).await?
            else {
                return Ok(outcome(
                    Account::SYNC_FAILED,
                    "background sync disabled during login",
                ));
            };
            if current.last_online_login_at != account.last_online_login_at
                || current.owner_hash != account.owner_hash
            {
                return Ok(outcome(Account::SYNC_FAILED, "account changed during sync"));
            }
            current.update().user_info(json!(session.user_info)).await?;
            let access = DatasetAccess {
                token: token.clone(),
                owner: account.owner_hash,
                offline: false,
            };
            self.sync_datasets(&access, &current).await
        }
        .await;
        let logout = self.sessions.destroy_session(&token).await;
        let result = from_result(result);
        if result.status == Account::SYNC_SYNCED
            && let Err(error) = logout
        {
            return self
                .finish(id, outcome(Account::SYNC_PARTIAL, error.to_string()))
                .await;
        }
        self.finish(id, result).await
    }

    async fn usable_account(id: i64, days: u32) -> Result<Option<Account>> {
        Ok(Account::query()
            .filter(Account::id.eq(id))
            .filter(Account::with_usable_credentials(i64::from(days)))
            .first()
            .await?)
    }

    async fn finish(
        &self,
        id: i64,
        outcome: BackgroundSyncOutcome,
    ) -> Result<BackgroundSyncOutcome> {
        if let Some(mut current) = Account::query().filter(Account::id.eq(id)).first().await? {
            current
                .update()
                .last_background_sync_at(laravel::now().timestamp())
                .last_background_sync_status(outcome.status)
                .last_background_sync_error(outcome.error.clone())
                .await?;
        }
        Ok(outcome)
    }

    async fn sync_datasets(
        &self,
        access: &DatasetAccess,
        account: &Account,
    ) -> Result<BackgroundSyncOutcome> {
        let mut keys: Vec<_> = self
            .config
            .background_sync
            .datasets
            .iter()
            .filter(|name| {
                self.config
                    .datasets
                    .get(*name)
                    .is_some_and(|spec| !spec.parameterized)
            })
            .map(DatasetKey::unparameterized)
            .collect();
        keys.sort_by_key(is_crawl);
        let mut outcomes = Outcomes::default();
        for key in keys {
            outcomes.record(
                &key.dataset,
                self.repository.sync(access, &key).await.map(|_| ()),
            )?;
        }
        let due = self.config.background_sync.courses.enabled
            && account.last_course_sync_at.is_none_or(|last| {
                let cutoff = laravel::now()
                    .minus(interval(self.config.background_sync.courses.interval).minutes());
                last <= cutoff.timestamp()
            });
        if due {
            let course_result = self.sync_courses(access).await;
            if course_result
                .as_ref()
                .is_ok_and(|courses| courses.synced > 0 || courses.errors.is_empty())
                && let Some(mut current) =
                    Self::usable_account(account.id, self.config.background_sync.credential_days)
                        .await?
            {
                current
                    .update()
                    .last_course_sync_at(laravel::now().timestamp())
                    .await?;
            }
            match course_result {
                Ok(courses) => {
                    outcomes.synced += courses.synced;
                    outcomes.errors.extend(courses.errors);
                }
                Err(error) => outcomes.record("courses", Err(error))?,
            }
        }
        Ok(outcomes.finish())
    }

    async fn sync_courses(&self, access: &DatasetAccess) -> Result<Outcomes> {
        let list_key = DatasetKey::unparameterized("classes");
        let list = self
            .repository
            .read(access, &list_key, false)
            .await?
            .data
            .unwrap_or_default();
        let mut outcomes = Outcomes::default();
        for class in entries(&list["classes"]) {
            let Some(params) = class["join_link"]["params"].as_object() else {
                continue;
            };
            let key = DatasetKey::new("class_detail", params.clone());
            let detail = match self.repository.sync(access, &key).await {
                Ok(result) => {
                    outcomes.synced += 1;
                    result.read.data.unwrap_or_default()
                }
                Err(error) => {
                    outcomes.record("class_detail", Err(error))?;
                    continue;
                }
            };
            for material in entries(&detail["course_materials"]) {
                let Some(key) = meeting_key(material) else {
                    continue;
                };
                let meeting = match self.repository.sync(access, &key).await {
                    Ok(result) => {
                        outcomes.synced += 1;
                        result.read.data.unwrap_or_default()
                    }
                    Err(error) => {
                        outcomes.record("meeting_detail", Err(error))?;
                        continue;
                    }
                };
                if self.config.archive.files.enabled {
                    let candidates =
                        ArchivedFileStore::candidates(self.client.guard(), &meeting, &key);
                    if candidates.is_empty() {
                        continue;
                    }
                    let connection = self
                        .sessions
                        .connection(&access.token)
                        .await?
                        .ok_or(PortalError::SessionExpired)?;
                    for candidate in candidates {
                        let result = self
                            .files
                            .download(
                                &connection,
                                access.owner(),
                                &candidate,
                                class["course_info"]["name"].as_str(),
                            )
                            .await;
                        outcomes.record("course file", result.map(|_| ()))?;
                    }
                }
            }
        }
        Ok(outcomes)
    }
}

#[derive(Default)]
struct Outcomes {
    synced: usize,
    errors: Vec<String>,
}

impl Outcomes {
    fn record(&mut self, dataset: &str, result: Result<()>) -> Result<()> {
        match result {
            Ok(()) => self.synced += 1,
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(error),
            Err(error) => self.errors.push(format!("{dataset}: {error}")),
        }
        Ok(())
    }

    fn finish(self) -> BackgroundSyncOutcome {
        if self.errors.is_empty() {
            BackgroundSyncOutcome {
                status: Account::SYNC_SYNCED,
                error: None,
            }
        } else {
            let status = if self.synced == 0 {
                Account::SYNC_FAILED
            } else {
                Account::SYNC_PARTIAL
            };
            outcome(status, self.errors.join("; "))
        }
    }
}

fn outcome(status: &'static str, error: impl Into<String>) -> BackgroundSyncOutcome {
    BackgroundSyncOutcome {
        status,
        error: Some(error.into()),
    }
}

fn from_result(result: Result<BackgroundSyncOutcome>) -> BackgroundSyncOutcome {
    result.unwrap_or_else(|error| outcome(Account::SYNC_FAILED, error.to_string()))
}

fn interval(value: u64) -> i64 {
    i64::try_from(value.max(1)).unwrap_or(i64::MAX)
}

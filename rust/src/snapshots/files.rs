use std::collections::HashSet;

use jiff::ToSpan;
use laravel::{cache, config::filesystems::DiskConfig, model::create, storage};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    config::portal::PortalArchiveFilesConfig,
    models::PortalArchivedFile,
    portal::{PortalConnection, PortalError, PortalUrlGuard},
};

use super::{DatasetKey, Result, SnapshotError, archive::student, scalar};

#[derive(Debug)]
pub struct ArchivedFileCandidate {
    pub source_url: String,
    pub kind: &'static str,
    pub title: Option<String>,
    pub course_key: Option<String>,
    pub meeting_id: Option<String>,
    pub meeting_number: Option<i64>,
}

pub struct ArchivedFileStore {
    config: PortalArchiveFilesConfig,
}

impl ArchivedFileStore {
    pub fn new(config: PortalArchiveFilesConfig) -> Self {
        Self { config }
    }

    pub(crate) fn publishing_disk(&self) -> laravel::Result<storage::Disk> {
        let config = laravel::config();
        let disk = match config.filesystems.disks.get(&self.config.disk) {
            Some(DiskConfig::ReadThrough(disk)) => &disk.primary,
            _ => &self.config.disk,
        };
        storage::disk(disk)
    }

    pub fn candidates(
        guard: &PortalUrlGuard,
        meeting: &Value,
        key: &DatasetKey,
    ) -> Vec<ArchivedFileCandidate> {
        let materials = &meeting["materials"];
        let rps = &meeting["rps_info"];
        let number = [&materials["assignment_topic"], &materials["main_topic"]]
            .into_iter()
            .filter_map(Value::as_str)
            .find_map(|text| {
                let text = text.to_lowercase();
                let (_, rest) = text.split_once("pertemuan")?;
                rest.trim()
                    .trim_start_matches("ke")
                    .trim_start_matches([' ', '-'])
                    .split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse::<i64>()
                    .ok()
            });
        let mut seen = HashSet::new();
        [
            (
                "modul",
                &materials["main_material_iframe"],
                &materials["main_topic"],
            ),
            (
                "latihan",
                &materials["assignment_material_iframe"],
                &materials["assignment_topic"],
            ),
            ("rps", &rps["file_link"], &rps["file_text"]),
        ]
        .into_iter()
        .filter_map(|(kind, reference, title)| {
            let url = guard
                .assert_campus_file_url(reference.as_str()?)
                .ok()?
                .to_string();
            seen.insert(url.clone()).then(|| ArchivedFileCandidate {
                source_url: url,
                kind,
                title: title
                    .as_str()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(|title| title.chars().take(255).collect()),
                course_key: key.params.get("courses_id").and_then(scalar),
                meeting_id: (kind != "rps")
                    .then(|| key.params.get("meeting_id").and_then(scalar))
                    .flatten(),
                meeting_number: if kind == "rps" { None } else { number },
            })
        })
        .collect()
    }

    pub async fn download(
        &self,
        connection: &PortalConnection,
        owner: &str,
        candidate: &ArchivedFileCandidate,
        course_name: Option<&str>,
    ) -> Result<PortalArchivedFile> {
        if !self.config.enabled || !student(owner) {
            return Err(SnapshotError::InvalidFile);
        }
        if let Some(file) = PortalArchivedFile::query()
            .filter(PortalArchivedFile::for_owner(owner))
            .filter(PortalArchivedFile::source_url.eq(&candidate.source_url))
            .first()
            .await?
            && storage::disk(&self.config.disk)?
                .exists(&blob_path(&file.sha256)?)
                .await?
        {
            return Ok(file);
        }
        let mut response = connection.get_campus_file(&candidate.source_url).await?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|size| size > self.config.max_file_size)
        {
            return Err(SnapshotError::InvalidFile);
        }
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|header| header.to_str().ok())
            .unwrap_or("application/octet-stream")
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(127)
            .collect::<String>();
        if mime == "text/html" || mime == "application/xhtml+xml" {
            return Err(SnapshotError::InvalidFile);
        }
        let filename = response
            .url()
            .path_segments()
            .and_then(Iterator::last)
            .filter(|value| !value.is_empty())
            .unwrap_or("download")
            .chars()
            .take(255)
            .collect::<String>();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| PortalError::Connection)?
        {
            if (bytes.len() as u64).saturating_add(chunk.len() as u64) > self.config.max_file_size {
                return Err(SnapshotError::InvalidFile);
            }
            bytes.extend_from_slice(&chunk);
        }
        self.store(owner, candidate, course_name, filename, mime, bytes)
            .await
    }

    async fn store(
        &self,
        owner: &str,
        candidate: &ArchivedFileCandidate,
        course_name: Option<&str>,
        filename: String,
        mime: String,
        bytes: Vec<u8>,
    ) -> Result<PortalArchivedFile> {
        if bytes.is_empty() {
            return Err(SnapshotError::InvalidFile);
        }
        let size = i64::try_from(bytes.len()).map_err(|_| SnapshotError::InvalidFile)?;
        let hash = hex::encode(Sha256::digest(&bytes));
        let lock = cache::lock(&format!("portal_archive_blob_{hash}"), 60.seconds())?;
        if !lock.acquire().await? {
            return Err(SnapshotError::Busy);
        }
        let result: Result<PortalArchivedFile> = async {
            let disk = self.publishing_disk()?;
            let path = blob_path(&hash)?;
            if !disk.exists(&path).await? {
                disk.put(&path, bytes).await?;
            }
            let course_name = course_name.map(|name| name.chars().take(255).collect::<String>());
            let now = laravel::now().timestamp();
            if let Some(mut file) = PortalArchivedFile::query()
                .filter(PortalArchivedFile::for_owner(owner))
                .filter(PortalArchivedFile::source_url.eq(&candidate.source_url))
                .first()
                .await?
            {
                file.update()
                    .course_key(candidate.course_key.clone())
                    .course_name(course_name)
                    .meeting_id(candidate.meeting_id.clone())
                    .meeting_number(candidate.meeting_number)
                    .kind(candidate.kind)
                    .title(candidate.title.clone())
                    .filename(filename)
                    .mime(mime)
                    .size(size)
                    .sha256(hash)
                    .archived_at(now)
                    .await?;
                return Ok(file);
            }
            Ok(create!(PortalArchivedFile {
                owner_hash: owner,
                course_key: candidate.course_key.clone(),
                course_name: course_name,
                meeting_id: candidate.meeting_id.clone(),
                meeting_number: candidate.meeting_number,
                kind: candidate.kind,
                title: candidate.title.clone(),
                source_url: &candidate.source_url,
                filename: filename,
                mime: mime,
                size: size,
                sha256: hash,
                archived_at: now,
            })
            .await?)
        }
        .await;
        let released = lock.release().await;
        let file = result?;
        released?;
        Ok(file)
    }

    pub async fn find(&self, owner: &str, id: i64) -> Result<Option<PortalArchivedFile>> {
        Ok(PortalArchivedFile::query()
            .filter(PortalArchivedFile::for_owner(owner))
            .filter(PortalArchivedFile::id.eq(id))
            .first()
            .await?)
    }

    pub async fn contents(&self, owner: &str, id: i64) -> Result<Option<Vec<u8>>> {
        let Some(file) = self.find(owner, id).await? else {
            return Ok(None);
        };
        let disk = storage::disk(&self.config.disk)?;
        let path = blob_path(&file.sha256)?;
        if !disk.exists(&path).await? {
            return Ok(None);
        }
        Ok(Some(
            disk.get_with_limit(&path, self.config.max_file_size)
                .await?
                .to_vec(),
        ))
    }

    pub async fn delete_owner(&self, owner: &str) -> Result<u64> {
        let owners = PortalArchivedFile::for_owner(owner);
        let files = PortalArchivedFile::query()
            .filter(owners.clone())
            .get()
            .await?;
        let count = PortalArchivedFile::query().filter(owners).delete().await?;
        let hashes: HashSet<_> = files.into_iter().map(|file| file.sha256).collect();
        for hash in hashes {
            let lock = cache::lock(&format!("portal_archive_blob_{hash}"), 60.seconds())?;
            if !lock.acquire().await? {
                continue;
            }
            let result: Result<()> = async {
                if !PortalArchivedFile::query()
                    .filter(PortalArchivedFile::sha256.eq(&hash))
                    .exists()
                    .await?
                {
                    storage::disk(&self.config.disk)?
                        .delete(&blob_path(&hash)?)
                        .await?;
                }
                Ok(())
            }
            .await;
            let released = lock.release().await;
            result?;
            released?;
        }
        Ok(count)
    }
}

pub(crate) fn blob_path(hash: &str) -> Result<String> {
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SnapshotError::InvalidFile);
    }
    Ok(format!("portal-archive/{}/{hash}", &hash[..2]))
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::config::portal::PortalConfig;
    use laravel::Application;

    fn app() -> Application {
        crate::testing::configure()
            .with_envs([
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", "sqlite::memory:"),
            ])
            .refresh_database()
            .create()
    }

    #[laravel::test(app = app)]
    async fn storing_legacy_blob_bytes_writes_the_shared_copy(
        _app: Application,
    ) -> laravel::Result<()> {
        let root = tempfile::tempdir()?;
        let shared = crate::testing::configure()
            .with_envs([
                ("PORTAL_SHARED_PRIVATE_ROOT", root.path().to_str().unwrap()),
                ("DB_CONNECTION", "sqlite"),
                ("DATABASE_URL", "sqlite::memory:"),
            ])
            .refresh_database()
            .create();
        shared
            .scope(async || {
                let legacy = storage::fake("local")?;
                let bytes = b"%PDF-legacy";
                let hash = hex::encode(Sha256::digest(bytes));
                let path = blob_path(&hash)?;
                legacy.put(&path, bytes.as_slice()).await?;
                assert!(!root.path().join(&path).exists());
                let config = laravel::config();
                let store =
                    ArchivedFileStore::new(config.section::<PortalConfig>().archive.files.clone());
                let file = store
                    .store(
                        "student_example",
                        &ArchivedFileCandidate {
                            source_url: "https://portal.invalid/portal/files/new.pdf".into(),
                            kind: "modul",
                            title: None,
                            course_key: None,
                            meeting_id: None,
                            meeting_number: None,
                        },
                        None,
                        "new.pdf".into(),
                        "application/pdf".into(),
                        bytes.to_vec(),
                    )
                    .await?;
                assert_eq!(file.sha256, hash);
                assert_eq!(std::fs::read(root.path().join(path))?, bytes);
                Ok(())
            })
            .await
    }
}

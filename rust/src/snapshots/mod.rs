mod archive;
mod background;
mod builder;
mod diff;
mod files;
mod legacy;
mod offline;
mod rekey;
mod repository;
mod store;

#[cfg(all(test, feature = "sqlite"))]
mod tests;

pub use archive::{ArchiveRead, DataArchive};
pub use background::{BackgroundSync, BackgroundSyncOutcome};
pub(crate) use builder::AssignmentTargetLookup;
pub use builder::{DatasetBuilder, PortalDatasetBuilder, is_crawl};
pub use diff::{ArchiveChange, ArchiveDiff, compare};
pub(crate) use files::blob_path;
pub use files::{ArchivedFileCandidate, ArchivedFileStore};
pub use offline::{DatasetAccess, OfflineAccess, OfflineLogin};
pub use repository::{DatasetRead, DatasetRepository, RefreshRequest, SyncOutcome};
pub use store::{DatasetKey, Snapshot, SnapshotSource, SnapshotStatus, SnapshotStore};

use serde_json::Value;

pub type Result<T> = std::result::Result<T, SnapshotError>;

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error("snapshot storage failed: {0}")]
    Framework(laravel::Error),
    #[error(transparent)]
    Portal(#[from] crate::portal::PortalError),
    #[error(transparent)]
    Extraction(#[from] crate::extractors::ExtractionError),
    #[error("unknown portal dataset: {0}")]
    UnknownDataset(String),
    #[error("missing or invalid dataset parameter: {0}")]
    InvalidParameter(&'static str),
    #[error("portal dataset sync is already running")]
    Busy,
    #[error("portal dataset is unavailable offline")]
    Offline,
    #[error("course file is not eligible for archiving")]
    InvalidFile,
}

impl From<laravel::Error> for SnapshotError {
    fn from(error: laravel::Error) -> Self {
        Self::Framework(error)
    }
}

fn entries(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "" }.to_string()),
        _ => None,
    }
}

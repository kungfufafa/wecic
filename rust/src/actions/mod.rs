mod operation;
mod outbox;
mod submission;

pub use operation::*;
pub use outbox::*;
pub use submission::*;

#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("Portal action storage failed")]
pub struct StorageError;

#[cfg(test)]
mod tests;

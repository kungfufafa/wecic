use crate::config::portal::PortalConfig;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortalFetchPolicy {
    force_fresh: bool,
    request_delay: Duration,
}

impl PortalFetchPolicy {
    pub fn new(config: &PortalConfig) -> Self {
        Self {
            force_fresh: false,
            request_delay: Duration::from_millis(config.request_delay),
        }
    }

    pub fn forces_fresh(self) -> bool {
        self.force_fresh
    }

    pub fn request_delay(self) -> Duration {
        self.request_delay
    }

    pub fn with_fresh(self, force: bool) -> Self {
        Self {
            force_fresh: self.force_fresh || force,
            ..self
        }
    }

    pub fn with_request_delay(self, delay: Duration) -> Self {
        Self {
            request_delay: self.request_delay.min(delay),
            ..self
        }
    }
}

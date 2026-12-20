mod fixtures;
mod routes;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use laravel::config::Config;
use laravel::context::Context;
use reqwest::{Request, Response};
use serde::{Deserialize, Serialize};

use crate::config::portal::PortalConfig;
use crate::portal::{PortalError, PortalUrlGuard};

pub(crate) use routes::register_routes;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) enum Mode {
    Demo,
    E2e,
}

impl Mode {
    fn from_config(config: &Config) -> Option<Self> {
        match config.app.env.as_str() {
            "e2e" => Some(Self::E2e),
            "local"
                if config
                    .get::<PortalConfig>()
                    .is_some_and(|portal| portal.demo) =>
            {
                Some(Self::Demo)
            }
            _ => None,
        }
    }

    pub(crate) fn current() -> Option<Self> {
        Context::current()?;
        Self::from_config(&laravel::config())
    }

    pub(crate) fn identity(self) -> (&'static str, BTreeMap<String, String>) {
        let (username, name, nim) = match self {
            Self::Demo => ("demo-mahasiswa", "Mahasiswa Contoh", fixtures::DEMO_NIM),
            Self::E2e => ("e2e-mahasiswa", "Mahasiswa E2E", "e2e-mahasiswa"),
        };
        (
            username,
            BTreeMap::from([("name".into(), name.into()), ("nim".into(), nim.into())]),
        )
    }

    pub(crate) async fn respond(
        self,
        config: &PortalConfig,
        guard: &PortalUrlGuard,
        request: &Request,
    ) -> Result<Response, PortalError> {
        match self {
            Self::Demo => fixtures::respond(config, guard, request).await,
            Self::E2e => Err(PortalError::Connection),
        }
    }
}

pub(crate) fn configure_portal(environment: &str, portal: &mut PortalConfig) {
    if environment == "local" && portal.demo {
        portal.request_delay = 0;
        portal.scraping.max_retries = 1;
        portal.scraping.retry_delay = 0;
    }
}

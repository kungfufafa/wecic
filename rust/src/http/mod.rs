pub mod controllers;
pub mod errors;
pub mod middleware;
#[path = "controllers/portal/mod.rs"]
pub(crate) mod portal;
pub mod rate_limit;
pub mod requests;
#[path = "controllers/web_portal/mod.rs"]
pub(crate) mod web_portal;

#[path = "controllers/portal_data/mod.rs"]
pub(crate) mod portal_data;

use laravel::foundation::ApplicationBuilder;

use crate::config::portal::PortalConfig;
use errors::ApiExceptionRenderer;
use middleware::TrustConfiguredProxies;

pub fn configure(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder
        .with_middleware(|middleware, config| {
            middleware.prepend(ApiExceptionRenderer);
            TrustConfiguredProxies::configure(
                middleware,
                &config.section::<PortalConfig>().security,
            )
            .expect("TRUSTED_PROXIES must contain IP addresses, CIDR ranges, or *");
        })
        .with_errors(|errors, _| ApiExceptionRenderer::configure(errors))
}

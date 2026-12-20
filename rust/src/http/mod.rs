pub mod errors;
pub mod middleware;
pub mod rate_limit;
pub mod requests;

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

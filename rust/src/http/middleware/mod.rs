mod php_campus;
mod portal;
mod session;

pub(crate) use php_campus::PhpCampusCache;
pub(crate) use portal::error_envelope;
pub use portal::{
    EnsurePortalOnline, EnsurePortalWebSession, PortalSessionMiddleware, PortalSessionStatus,
};
pub(crate) use session::{MobileSessionCache, php_session};
pub use session::{PortalSession, StartPortalSession};

use laravel::Result;
use laravel::http::middleware::{InvalidProxy, PreventRequestForgery, TokenMismatch};
use laravel::http::{Middleware, MiddlewareConfig, Next, Request, Response};

use crate::auth::broadcast::PortalBroadcastActor;
use crate::config::portal::PortalSecurityConfig;

#[derive(Default)]
pub struct VerifyCsrfTokenMiddleware;

impl Middleware for VerifyCsrfTokenMiddleware {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        if StartPortalSession::is_token_request(&request) {
            return Ok(next.run(request).await);
        }

        request.headers_mut().remove("sec-fetch-site");
        PreventRequestForgery::new()
            .handle(request, next)
            .await
            .map_err(|error| {
                if error.downcast_ref::<TokenMismatch>().is_some() {
                    laravel::Error::new(419, TokenMismatch)
                } else {
                    error
                }
            })
    }
}

pub struct TrustConfiguredProxies;

impl TrustConfiguredProxies {
    pub fn configure(
        middleware: &mut MiddlewareConfig,
        config: &PortalSecurityConfig,
    ) -> std::result::Result<(), InvalidProxy> {
        if let Some(proxies) = config
            .trusted_proxies
            .as_deref()
            .filter(|proxies| !proxies.trim().is_empty())
        {
            middleware.try_trust_proxies(
                proxies
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct ResolvePortalBroadcastUser;

impl Middleware for ResolvePortalBroadcastUser {
    async fn handle(&self, mut request: Request, next: Next) -> Result<Response> {
        if let Some(session) =
            PortalSession::of(&request).filter(|session| session.has_campus_token())
        {
            request
                .extensions_mut()
                .insert(PortalBroadcastActor::new(session.id()));
        }
        Ok(next.run(request).await)
    }
}

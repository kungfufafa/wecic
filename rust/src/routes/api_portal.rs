use std::sync::Arc;

use laravel::broadcast::Channels;
use laravel::config::Config;
use laravel::prelude::*;

use crate::auth::broadcast::register_portal_channels;
use crate::auth::sanctum::{DatabaseMobileTokens, SanctumGuard};
use crate::config::portal::PortalConfig;
use crate::config::services::SanctumConfig;
use crate::http::middleware::{
    EnsurePortalOnline, MobileSessionCache, PortalSessionMiddleware, ResolvePortalBroadcastUser,
    StartPortalSession, VerifyCsrfTokenMiddleware,
};
use crate::http::portal::auth::{self, Auth};
use crate::http::portal::{account, notifications, password};
use crate::http::rate_limit::PortalRateLimiter;
use crate::portal::{PortalClient, PortalSessionManager};

pub(crate) fn routes(config: &Config) -> impl FnOnce(&mut Router) + 'static {
    let campus = Arc::new(Auth::new(PortalSessionManager::new(
        PortalClient::new(config.section::<PortalConfig>().clone())
            .expect("invalid campus portal configuration"),
    )));
    let guard = SanctumGuard::new(DatabaseMobileTokens, config.section::<SanctumConfig>());
    let lifetime = *config.session.lifetime;
    move |route| {
        for prefix in ["", "/v1"] {
            let campus = Arc::clone(&campus);
            route.prefix(prefix).group(|route| {
                route
                    .post("/auth/token", auth::login)
                    .middleware(
                        StartPortalSession::new(guard.clone(), MobileSessionCache, lifetime)
                            .with_php_database()
                            .token_mode(),
                    )
                    .middleware(VerifyCsrfTokenMiddleware)
                    .middleware(auth::InjectAuth(Arc::clone(&campus)))
                    .middleware(PortalRateLimiter::Login);

                route
                    .middleware((
                        StartPortalSession::new(guard.clone(), MobileSessionCache, lifetime)
                            .with_php_database(),
                        VerifyCsrfTokenMiddleware,
                        auth::InjectAuth(Arc::clone(&campus)),
                    ))
                    .group(|route| {
                        route
                            .post("/auth/login", auth::login)
                            .middleware(PortalRateLimiter::Login);
                        route.get("/auth/session", auth::check);
                        route
                            .post("/auth/session/refresh", auth::refresh)
                            .middleware(PortalRateLimiter::Action);
                        route.post("/auth/logout", auth::logout);

                        let mut channels = Channels::default();
                        register_portal_channels(&mut channels);
                        route
                            .post("/broadcasting/auth", channels)
                            .middleware(ResolvePortalBroadcastUser)
                            .middleware(PortalRateLimiter::ChannelAuth)
                            .middleware(auth::AuthorizeChannelSession);
                        route
                            .middleware(PortalSessionMiddleware::new(Arc::clone(&campus)))
                            .group(|route| {
                                route
                                    .delete("/account", account::destroy)
                                    .middleware(PortalRateLimiter::Action);
                                route
                                    .get("/auth/password/form", password::inspect)
                                    .middleware(EnsurePortalOnline::new(Arc::clone(&campus)));
                                route
                                    .post("/auth/password", password::change)
                                    .middleware(EnsurePortalOnline::new(Arc::clone(&campus)))
                                    .middleware(PortalRateLimiter::Action);
                                route.get("/notifications", notifications::index);
                                route.get(
                                    "/notifications/unread-count",
                                    notifications::unread_count,
                                );
                                route.post("/notifications/read", notifications::mark_read);
                                route.post("/devices/push-token", notifications::register_device);
                                route.delete("/devices/push-token", notifications::forget_device);
                            });
                    });
            });
        }
    }
}

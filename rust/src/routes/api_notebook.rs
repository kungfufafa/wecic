use std::sync::Arc;

use laravel::config::Config;
use laravel::prelude::Router;

use crate::auth::sanctum::{DatabaseMobileTokens, SanctumGuard};
use crate::config::{portal::PortalConfig, services::SanctumConfig};
use crate::http::controllers::notebook::{
    assistant, auth::CampusStatus, consent, courses, messages, notebooks, review, settings, sources,
};
use crate::http::middleware::{
    EnsurePortalOnline, MobileSessionCache, PortalSessionMiddleware, StartPortalSession,
    VerifyCsrfTokenMiddleware,
};
use crate::http::rate_limit::PortalRateLimiter;

pub(crate) fn routes(route: &mut Router, config: &Config) {
    let portal = Arc::new(
        CampusStatus::new(config.section::<PortalConfig>())
            .expect("the campus portal client configuration must be valid"),
    );
    let guard = SanctumGuard::new(DatabaseMobileTokens, config.section::<SanctumConfig>());
    let lifetime = *config.session.lifetime;
    for prefix in ["", "/v1"] {
        route
            .prefix(prefix)
            .middleware(
                StartPortalSession::new(guard.clone(), MobileSessionCache, lifetime)
                    .with_php_database(),
            )
            .middleware(VerifyCsrfTokenMiddleware)
            .middleware(PortalSessionMiddleware::new(portal.clone()))
            .group(|route| {
                route.get("/ai-consent", consent::show);
                route.get("/ai-settings", settings::show);
                route
                    .put("/ai-settings", settings::update)
                    .middleware(PortalRateLimiter::Action);
                route
                    .delete("/ai-settings", settings::destroy)
                    .middleware(PortalRateLimiter::Action);
                route
                    .post("/ai-consent", consent::store)
                    .middleware(PortalRateLimiter::Action);
                route
                    .delete("/ai-consent", consent::destroy)
                    .middleware(PortalRateLimiter::Action);
                route.get("/notebooks/review", review::index);
                route.post("/notebooks/review/resume", review::resume);
                route.post("/notebooks/review/{card}", review::grade);
                route.patch("/notebooks/review/{card}", review::update);
                route.post(
                    "/notebooks/{notebook}/messages/{message}/review-cards",
                    review::import,
                );
                route.post("/notebooks/{notebook}/notes", messages::store_note);
                route.get("/notebooks", notebooks::index);
                route.post("/notebooks", notebooks::store);
                route.post("/notebooks/course", courses::store);
                route.get("/notebooks/{notebook}", notebooks::show);
                route.get("/notebooks/{notebook}/meetings", courses::meetings);
                route
                    .post("/notebooks/{notebook}/messages", assistant::ask)
                    .middleware(PortalRateLimiter::NotebookAi);
                route
                    .post("/notebooks/{notebook}/studio", assistant::studio)
                    .middleware(PortalRateLimiter::NotebookAi);
                route
                    .post("/notebooks/{notebook}/feedback", assistant::feedback)
                    .middleware(PortalRateLimiter::NotebookAi);
                route
                    .post("/notebooks/meetings", courses::add_meeting)
                    .middleware(PortalRateLimiter::NotebookSources);
                route
                    .post(
                        "/notebooks/{notebook}/meetings/sync",
                        courses::sync_meetings,
                    )
                    .middleware(EnsurePortalOnline::new(portal.clone()))
                    .middleware(PortalRateLimiter::Action);
                route
                    .post(
                        "/notebooks/{notebook}/notes/{message}/source",
                        sources::note_to_source,
                    )
                    .middleware(PortalRateLimiter::NotebookSources);
                route.patch("/notebooks/{notebook}", notebooks::update);
                route.delete("/notebooks/{notebook}", notebooks::destroy);
                route.delete("/notebooks/{notebook}/sources/{source}", sources::destroy);
                route
                    .post("/notebooks/{notebook}/sources", sources::store)
                    .middleware(PortalRateLimiter::NotebookSources);
                route
                    .post(
                        "/notebooks/{notebook}/sources/{source}/retry",
                        sources::retry,
                    )
                    .middleware(PortalRateLimiter::NotebookSources);
                route.patch("/notebooks/{notebook}/messages/{message}", messages::update);
                route.delete(
                    "/notebooks/{notebook}/messages/{message}",
                    messages::destroy,
                );
                route
                    .get(
                        "/notebooks/{notebook}/sources/{source}/chunks",
                        sources::chunks,
                    )
                    .middleware(PortalRateLimiter::NotebookSources);
            });
    }
}

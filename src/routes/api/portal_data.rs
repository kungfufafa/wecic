use std::sync::Arc;

use laravel::{config::Config, prelude::*};

use crate::{
    auth::sanctum::{DatabaseMobileTokens, SanctumGuard},
    config::services::SanctumConfig,
    http::{
        handlers::portal_data::{self, PortalData},
        middleware::{
            EnsurePortalOnline, MobileSessionCache, PortalSessionMiddleware, StartPortalSession,
            VerifyCsrfTokenMiddleware,
        },
        rate_limit::PortalRateLimiter,
    },
};

pub(crate) fn routes(config: &Config) -> impl FnOnce(&mut Router) + 'static {
    let portal = Arc::new(PortalData::new(config));
    let guard = SanctumGuard::new(DatabaseMobileTokens, config.section::<SanctumConfig>());
    let lifetime = *config.session.lifetime;
    move |route| {
        for prefix in ["", "/v1"] {
            route.prefix(prefix).group(|route| {
                route.get("/metadata/endpoints", portal_data::endpoint_metadata);
                route.get("/support/parameter-help", portal_data::parameter_help);
                route.get(
                    "/support/validate-parameters",
                    portal_data::validate_parameters,
                );
                route
                    .get("/support/download", portal_data::support_download)
                    .middleware((
                        StartPortalSession::new(guard.clone(), MobileSessionCache, lifetime),
                        VerifyCsrfTokenMiddleware,
                        PortalSessionMiddleware::new(portal.clone()).page_mode(),
                        EnsurePortalOnline::new(portal.clone()).page_mode(),
                        portal_data::InjectPortalData(portal.clone()),
                    ));
                route
                    .middleware((
                        StartPortalSession::new(guard.clone(), MobileSessionCache, lifetime),
                        VerifyCsrfTokenMiddleware,
                        PortalSessionMiddleware::new(portal.clone()),
                        portal_data::InjectPortalData(portal.clone()),
                    ))
                    .group(|route| {
                        route.get("/profile", portal_data::profile);
                        route.get("/dashboard", portal_data::dashboard);
                        route.get("/action-items", portal_data::action_items);
                        route.get("/attendance/today", portal_data::today_attendance);
                        route
                            .post("/attendance", portal_data::mark_attendance)
                            .middleware(PortalRateLimiter::Action);
                        route.get("/lms/class", portal_data::classes);
                        route
                            .get("/lms/flow", portal_data::sipandai_flow)
                            .middleware(EnsurePortalOnline::new(portal.clone()))
                            .middleware(PortalRateLimiter::Read);
                        route.get("/schedule/class", portal_data::schedule);
                        route.get("/class", portal_data::merged_classes);
                        route
                            .get("/class/{id}", portal_data::class_detail)
                            .middleware(PortalRateLimiter::Read);
                        route
                            .get("/meeting/{meeting_id}", portal_data::meeting_detail)
                            .middleware(PortalRateLimiter::Read);
                        route.get("/finance/payments", portal_data::payments);
                        route.get("/portal/context", portal_data::portal_context);
                        route.get("/skkm", portal_data::skkm);
                        route.get("/academic/advising", portal_data::advising);
                        route.get("/academic/krs", portal_data::krs);
                        route.get("/academic/grades", portal_data::grades);
                        route.get("/academic/krs/{id}", portal_data::krs_detail);
                        route.get("/academic/transcript", portal_data::transcript);
                        route.get("/assignment/pending", portal_data::pending_assignments);
                        route
                            .post("/assignment", portal_data::assignment_upload)
                            .middleware(laravel::http::middleware::LimitUploads::megabytes(11))
                            .middleware(PortalRateLimiter::Action);
                        route
                            .delete("/assignment", portal_data::assignment_delete)
                            .middleware(EnsurePortalOnline::new(portal.clone()))
                            .middleware(PortalRateLimiter::Action);
                        route.get("/exam", portal_data::exams);
                        route.get("/exam/{id}", portal_data::exam_detail);
                        route
                            .post("/exam", portal_data::exam_upload)
                            .middleware(laravel::http::middleware::LimitUploads::megabytes(21))
                            .middleware(PortalRateLimiter::Action);
                        route.get("/operations/{operation}", portal_data::operation_status);
                        route.get("/outbox", portal_data::outbox_index);
                        route.delete("/outbox/{item}", portal_data::outbox_cancel);
                        route.get("/finance/summary", portal_data::finance_summary);
                        route.get("/thesis", portal_data::thesis);
                        route.get("/thesis/readiness", portal_data::thesis_readiness);
                        route.get("/library", portal_data::library);
                        route.get("/library/theses", portal_data::thesis_repository);
                        route.get("/announcement", portal_data::announcements);
                        route.get("/announcement/{id}", portal_data::announcement_detail);
                        route.get("/archive", portal_data::archive_summary);
                        route
                            .delete("/archive", portal_data::archive_destroy)
                            .middleware(PortalRateLimiter::Action);
                        route.get("/archive/files", portal_data::archive_files);
                        route
                            .post("/archive/files/sync", portal_data::archive_class)
                            .middleware(EnsurePortalOnline::new(portal.clone()))
                            .middleware(PortalRateLimiter::Action);
                        route.get("/archive/files/{file}", portal_data::archive_file);
                        route.get(
                            "/archive/background-sync",
                            portal_data::background_sync_status,
                        );
                        route
                            .patch("/archive/background-sync", portal_data::background_sync)
                            .middleware(PortalRateLimiter::Action);
                        route.get("/archive/{dataset}", portal_data::archive_versions);
                        route.get(
                            "/archive/versions/{version}",
                            portal_data::show_archive_version,
                        );
                        route.get(
                            "/archive/versions/{version}/export",
                            portal_data::export_archive_version,
                        );
                        route.post(
                            "/archive/versions/{version}/accept",
                            portal_data::accept_archive_version,
                        );
                        route.post(
                            "/archive/versions/{version}/reject",
                            portal_data::reject_archive_version,
                        );
                        route
                            .post("/refresh", portal_data::refresh)
                            .middleware(EnsurePortalOnline::new(portal.clone()))
                            .middleware(PortalRateLimiter::Action);
                    });
            });
        }
    }
}

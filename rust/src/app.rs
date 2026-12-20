use laravel::Application;
use laravel::config::filesystems::{Filesystems, LocalDisk, ReadThroughDisk};
use laravel::config::queue::{FailedJobs, Queue};
use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::TrimStrings;

use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::config::services::{SanctumConfig, ServicesConfig};
use crate::http::requests::portal_password_trim_exceptions;
use crate::{demo, routes};

laravel::db::migrations!(fn migrations = "database/migrations");

pub(crate) const SHARED_PRIVATE_DISK: &str = "portal-shared-private";

pub fn configure() -> ApplicationBuilder {
    crate::http::configure(Application::configure())
        .with_migrations(migrations())
        .with_middleware(|middleware, _| {
            middleware.replace(TrimStrings::except(portal_password_trim_exceptions()));
        })
        .with_config(|config, env| {
            let mut queue = Queue::from_env(env);
            if env.get::<String>("DB_QUEUE_FAILED_TABLE").is_none()
                && let FailedJobs::Database(failed) = &mut queue.failed
            {
                failed.table = "rust_failed_jobs".into();
            }
            config.set(queue);
            let mut portal = PortalConfig::from_env(env);
            let mut notebook = NotebookConfig::from_env(env);
            if let Some(root) = env
                .get::<String>("PORTAL_SHARED_PRIVATE_ROOT")
                .filter(|root| !root.trim().is_empty())
            {
                let mut filesystems = Filesystems::from_env(env);
                filesystems.add_disk("php-private", LocalDisk::new(root));
                filesystems.add_disk(
                    SHARED_PRIVATE_DISK,
                    ReadThroughDisk::new("php-private", "local").without_promotion(),
                );
                config.set(filesystems);
                if portal.archive.files.disk == "local" {
                    portal.archive.files.disk = SHARED_PRIVATE_DISK.into();
                }
                if notebook.uploads.disk == "local" {
                    notebook.uploads.disk = SHARED_PRIVATE_DISK.into();
                }
            }
            demo::configure_portal(config.app.env.as_str(), &mut portal);
            config.set(portal);
            config.set(crate::http::middleware::PhpCampusCache::from_env(env));
            config.set(notebook);
            config.set(ServicesConfig::from_env(env));
            config.set(SanctumConfig::from_env(env));
        })
        .with_commands(|commands, _| {
            crate::console::register_commands(commands);
        })
        .with_routing(|routing, config| {
            let portal_routes = routes::api_portal::routes(config);
            let notebook_config = config.clone();
            routing
                .web(routes::web::routes)
                .web(routes::web_app::routes)
                .api(routes::api::routes)
                .api(portal_routes)
                .api(move |route| routes::api_notebook::routes(route, &notebook_config))
                .api(routes::api_portal_data::routes(config))
                .health("/up");
            demo::register_routes(routing, config);
            routing.web(routes::web_portal::routes);
        })
}

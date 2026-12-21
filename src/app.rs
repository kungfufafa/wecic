use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::TrimStrings;

use crate::config::filesystems::{SHARED_PRIVATE_DISK, shared_private_root};
use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::config::services::{SanctumConfig, ServicesConfig};
use crate::http::errors::ApiExceptionRenderer;
use crate::http::middleware::TrustConfiguredProxies;
use crate::http::requests::portal_password_trim_exceptions;
use crate::{demo, routes};

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_config(|config, env| {
            let mut portal = PortalConfig::from_env(env);
            let mut notebook = NotebookConfig::from_env(env);
            if shared_private_root(env).is_some() {
                if portal.archive.files.disk == "local" {
                    portal.archive.files.disk = SHARED_PRIVATE_DISK.into();
                }
                if notebook.uploads.disk == "local" {
                    notebook.uploads.disk = SHARED_PRIVATE_DISK.into();
                }
            }
            demo::configure_portal(config.app.env.as_str(), &mut portal);
            config.set(portal);
            config.set(notebook);
            config.set(ServicesConfig::from_env(env));
            config.set(SanctumConfig::from_env(env));
        })
        .with_commands(|commands, _| {
            crate::console::register_commands(commands);
        })
        .with_routing(|routing, config| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes(config))
                .health("/up");
            demo::register_routes(routing, config);
        })
        .with_middleware(|middleware, config| {
            middleware.prepend(ApiExceptionRenderer);
            TrustConfiguredProxies::configure(
                middleware,
                &config.section::<PortalConfig>().security,
            )
            .expect("TRUSTED_PROXIES must contain IP addresses, CIDR ranges, or *");
            middleware.replace(TrimStrings::except(portal_password_trim_exceptions()));
        })
        .with_errors(|errors, _| ApiExceptionRenderer::configure(errors))
}

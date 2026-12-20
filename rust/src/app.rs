use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::config::services::{SanctumConfig, ServicesConfig};
use crate::{demo, routes};

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_config(|config, env| {
            let mut portal = PortalConfig::from_env(env);
            demo::configure_portal(config.app.env.as_str(), &mut portal);
            config.set(portal);
            config.set(NotebookConfig::from_env(env));
            config.set(ServicesConfig::from_env(env));
            config.set(SanctumConfig::from_env(env));
        })
        .with_routing(|routing, config| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .health("/up");
            demo::register_routes(routing, config);
        })
}

use laravel::Application;
use laravel::config::queue::{FailedJobs, Queue};
use laravel::foundation::ApplicationBuilder;

use crate::config::notebook::NotebookConfig;
use crate::config::portal::PortalConfig;
use crate::config::services::{SanctumConfig, ServicesConfig};
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_config(|config, env| {
            let mut queue = Queue::from_env(env);
            if env.get::<String>("DB_QUEUE_FAILED_TABLE").is_none()
                && let FailedJobs::Database(failed) = &mut queue.failed
            {
                failed.table = "rust_failed_jobs".into();
            }
            config.set(queue);
            config.set(PortalConfig::from_env(env));
            config.set(NotebookConfig::from_env(env));
            config.set(ServicesConfig::from_env(env));
            config.set(SanctumConfig::from_env(env));
        })
        .with_commands(|commands, _| {
            crate::console::register_commands(commands);
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .health("/up");
        })
}

pub mod api;
pub(crate) mod api_portal_data;
pub mod web;

pub(crate) fn register_portal_data(
    routing: &mut laravel::routing::Routing,
    config: &laravel::config::Config,
) {
    routing.api(api_portal_data::routes(config));
    routing.api(api_portal_data::register_offline_auth(config));
}

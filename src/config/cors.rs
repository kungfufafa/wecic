use laravel::config::cors::Cors;
use laravel::config::{self, Env};

#[config::section]
fn cors(_env: &Env) -> Cors {
    Cors::default()
}

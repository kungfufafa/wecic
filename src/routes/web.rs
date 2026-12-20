use laravel::prelude::*;
use laravel::view::View;

pub fn routes(route: &mut Router) {
    route.get("/rust/status", status);
}

async fn status() -> View {
    let app_name = laravel::config().app.name.clone();

    view("status", data! { app_name })
}

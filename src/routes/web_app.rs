use laravel::prelude::*;

use crate::http::web_portal::RequireCampus;

#[path = "../http/controllers/web/mod.rs"]
mod web;

pub(crate) fn routes(route: &mut Router) {
    route.get("/", web::guest::home);
    route.get("/login", web::guest::login);
    route.get("/privasi", web::legal::privacy);
    route.get("/bantuan", web::legal::support);
    route.get("/hapus-data", web::legal::data_deletion);

    route.middleware(RequireCampus).group(|route| {
        route.get("/password", web::auth::password);
        route.get("/notebook", web::notebook::index);
        route.get("/notebook/ulasan", web::notebook::review);
        route.get("/notebook/pengaturan-ai", web::notebook::ai_settings);
    });
    route
        .get("/notebook/{id}", web::notebook::show)
        .middleware((web::notebook::NumericNotebookId, RequireCampus));
}

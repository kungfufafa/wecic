use laravel::prelude::*;
use laravel::view::View;

use crate::http::handlers::web;
use crate::http::handlers::web_portal::{self as portal, RequireCampus, ValidatePage};

pub fn routes(route: &mut Router) {
    route.get("/rust/status", status);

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

        route.get("/dashboard", portal::dashboard);
        route.get("/profile", portal::profile);
        route.get("/finance", portal::finance);
        route.get("/class", portal::classes);
        route.get("/class/{id}", portal::class);
        route.get("/meeting/{meeting_id}", portal::meeting);
        route.get("/exam", portal::exams);
        route.get("/exam/{id}", portal::exam);
        route.get("/krs", portal::krs);
        route.get("/grades", portal::grades);
        route.get("/transcript", portal::transcript);
        route.get("/announcement", portal::announcements);
        route.get("/skkm", portal::skkm);
        route.get("/thesis", portal::thesis);
        route.get("/library", portal::library);
        route.get("/library/theses", portal::library_theses);
        route.get("/more", portal::more);
        route.get("/account/delete", portal::account_delete);
        route.get("/notifications", portal::notifications);
        route.get("/archive", portal::archive::index);
    });

    route
        .get("/notebook/{id}", web::notebook::show)
        .middleware((web::notebook::NumericNotebookId, RequireCampus));
    route
        .get("/krs/{id}", portal::krs_detail)
        .middleware((ValidatePage::Krs, RequireCampus));
    route
        .get("/announcement/{id}", portal::announcements::show)
        .middleware((ValidatePage::Announcement, RequireCampus));
    route
        .get("/archive/{dataset}", portal::archive::show)
        .middleware((ValidatePage::Archive, RequireCampus));
    route
        .get("/archive/versions/{version}/print", portal::archive::print)
        .middleware((ValidatePage::ArchiveVersion, RequireCampus));
}

async fn status() -> View {
    let app_name = laravel::config().app.name.clone();

    view("status", data! { app_name })
}

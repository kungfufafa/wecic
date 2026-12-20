use laravel::prelude::*;

use crate::http::web_portal::{self as portal, RequireCampus, ValidatePage};

pub(crate) fn routes(route: &mut Router) {
    route.middleware(RequireCampus).group(|route| {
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

use std::fs;
use std::path::Path;

use laravel::Application;
use laravel::http::Request;
use laravel::testing::prelude::*;
use laravel::view::{View, view};
use serde_json::json;

const CORE_PAGES: &[(&str, &str)] = &[
    ("auth.login", r#"id="login-form""#),
    ("auth.password", r#"id="form-change-password""#),
    ("dashboard", r#"data-dashboard-layout"#),
    ("academic.grades", r#"id="grades-panel""#),
    ("academic.krs", r#"id="krs-panel-semester""#),
    ("academic.krs-show", r#"data-krs-id="42""#),
    ("academic.transcript", r#"id="transcript-table""#),
    ("profile", r#"id="profile-name""#),
    ("classes.index", r#"id="view-blocking""#),
    (
        "classes.show",
        r#"data-outbox-match="class:42 course:course-3""#,
    ),
    ("meetings.show", r#"data-outbox-match="meeting:meeting-7""#),
];

const REMAINING_PAGES: &[(&str, &str)] = &[
    ("account.delete", "account-delete"),
    ("announcements.index", "announcement-index"),
    ("announcements.show", "announcement-show"),
    ("archive.index", "archive-index"),
    ("archive.print", "archive-print"),
    ("archive.show", "archive-show"),
    ("errors.404", "error-404"),
    ("errors.503", "error-503"),
    ("exams.index", "exam-index"),
    ("exams.show", "exam-show"),
    ("finance.index", "finance"),
    ("legal.data-deletion", "legal-data-deletion"),
    ("legal.privacy", "legal-privacy"),
    ("legal.support", "legal-support"),
    ("library.index", "library-index"),
    ("library.theses", "library-theses"),
    ("more", "more-index"),
    ("notifications.index", "notification-index"),
    ("skkm.index", "skkm-index"),
    ("thesis.index", "thesis-index"),
];

const COMPONENTS: &[(&str, &str, &str, &str)] = &[
    (
        "academic-menu",
        "academic_menu",
        r#"academic_menu("grades", underline=true)"#,
        "Menu akademik",
    ),
    (
        "alert",
        "alert",
        r#"alert(tone="warning", icon=true, title="Peringatan", slot=text)"#,
        "border-s-warning",
    ),
    (
        "avatar",
        "avatar",
        r#"avatar(size="lg", attrs={"data-user-avatar": true}, slot="M")"#,
        "data-user-avatar",
    ),
    (
        "back-link",
        "back_link",
        r#"back_link(href="/dashboard", slot="Kembali")"#,
        "href=\"/dashboard\"",
    ),
    (
        "badge",
        "badge",
        r#"badge(tone="error", slot="Belum dibayar")"#,
        "bg-danger-soft",
    ),
    (
        "brand-logo",
        "brand_logo",
        r#"brand_logo(onDark=true)"#,
        "/icons/wecic-logo.svg",
    ),
    (
        "breadcrumb",
        "breadcrumb",
        r#"breadcrumb(routeName="class.show", size="md")"#,
        "Detail kelas",
    ),
    (
        "button",
        "button",
        r#"button(variant="secondary", size="sm", attrs={"type": "submit"}, slot=text)"#,
        "type=\"submit\"",
    ),
    (
        "card/body",
        "body",
        r#"body(slot=text)"#,
        "data-slot=\"card-body\"",
    ),
    (
        "card/footer",
        "footer",
        r#"footer(slot=text)"#,
        "data-slot=\"card-footer\"",
    ),
    (
        "card/header",
        "header",
        r#"header(slot=text)"#,
        "data-slot=\"card-header\"",
    ),
    (
        "card/index",
        "card",
        r#"card(as="article", title="Tagihan", titleId="tagihan", subtitle="Semester 1", slot=text)"#,
        "id=\"tagihan\"",
    ),
    ("card/subtitle", "subtitle", r#"subtitle(slot=text)"#, "<p"),
    ("card/title", "title", r#"title(as="h3", slot=text)"#, "<h3"),
    (
        "empty-state",
        "empty_state",
        r#"empty_state(title="Belum tersedia", icon="calendar", subtitle=text)"#,
        "data-icon=\"calendar\"",
    ),
    (
        "field",
        "field",
        r#"field(label="NIM", for="nim", hint="Isi NIM", error="NIM salah")"#,
        "id=\"nim-error\"",
    ),
    (
        "icon-tile",
        "icon_tile",
        r#"icon_tile(tone="success", icon="home", iconSize="xl", attrs={"data-sample": true})"#,
        "data-sample",
    ),
    (
        "icon",
        "icon",
        r#"icon("home", size="lg")"#,
        "data-icon=\"home\"",
    ),
    (
        "input",
        "input",
        r#"input(icon=true, toggle=true, attrs={"id": "password", "type": "password"})"#,
        "pe-11 ps-9",
    ),
    (
        "label",
        "label",
        r#"label(attrs={"for": "nim"}, slot="NIM")"#,
        "for=\"nim\"",
    ),
    (
        "link",
        "link",
        r#"link(href="/profile", slot="Profil")"#,
        "href=\"/profile\"",
    ),
    (
        "list-row",
        "list_row",
        r#"list_row(href="/class", leading="A", trailing="B", trailingAttrs={"id":"trailing"}, slot=text)"#,
        "id=\"trailing\"",
    ),
    ("list", "list", r#"list(as="ul", slot=text)"#, "<ul"),
    (
        "metric",
        "metric",
        r#"metric(label="SKS", value=21, valueAttrs={"id": "sks"}, note="Aktif")"#,
        "id=\"sks\"",
    ),
    (
        "modal/backdrop",
        "backdrop",
        r#"backdrop(attrs={"data-qr-test": true})"#,
        "data-qr-test",
    ),
    ("modal/body", "body", r#"body(slot=text)"#, "px-4 py-4"),
    ("modal/close", "close", "close()", "aria-label=\"Tutup\""),
    (
        "modal/header",
        "header",
        r#"header(slot=text)"#,
        "justify-between",
    ),
    (
        "modal/index",
        "modal",
        r#"modal(open=true, attrs={"id":"dialog"}, slot=text)"#,
        "aria-hidden=\"false\"",
    ),
    (
        "modal/panel",
        "panel",
        r#"panel(size="lg", attrs={"role":"dialog"}, slot=text)"#,
        "max-w-lg",
    ),
    (
        "modal/title",
        "title",
        r#"title(as="h3", slot=text)"#,
        "<h3",
    ),
    (
        "nav/bottom-item",
        "bottom_item",
        r#"bottom_item("/", "Beranda", icon("home"), "beranda", true)"#,
        "data-nav-badge=\"beranda\"",
    ),
    (
        "nav/rail-item",
        "rail_item",
        r#"rail_item("/class", "Kuliah", "class", railSlot="kuliah", active=true)"#,
        "data-rail-slot=\"kuliah\"",
    ),
    (
        "nav/sidebar-subitem",
        "sidebar_subitem",
        r#"sidebar_subitem("/exam", "Ujian", icon="exam", subSlot="exam", active=true)"#,
        "aria-current=\"location\"",
    ),
    (
        "page-header",
        "page_header",
        r#"page_header("Profil", subtitle="Mahasiswa", subtitleAttrs={"id":"page-subtitle"}, back="/", actions="Aksi")"#,
        "id=\"page-subtitle\"",
    ),
    (
        "page-hero",
        "page_hero",
        r#"page_hero(title=text, titleAttrs={"id":"hero-title"}, meta="Aktif", actions="Aksi", tabs="Tab", tabsAttrs={"class":"print:hidden"})"#,
        "data-slot=\"page-hero-tabs\"",
    ),
    (
        "section",
        "section",
        r#"section("Mata kuliah", "classes", count=3, countAttrs={"id":"count"}, href="/class", slot=text)"#,
        "id=\"count\"",
    ),
    (
        "select",
        "select",
        r#"select(attrs={"id":"semester"}, slot="Satu")"#,
        "id=\"semester\"",
    ),
    (
        "skeleton",
        "skeleton",
        r#"skeleton(as="span")"#,
        "data-slot=\"skeleton\"",
    ),
    ("spinner", "spinner", "spinner()", "animate-spin"),
    (
        "split",
        "split",
        r#"split(at="xl", aside="Catatan", asideAttrs={"id":"aside"}, slot=text)"#,
        "data-slot=\"split-aside\"",
    ),
    (
        "stat-strip",
        "stat_strip",
        r#"stat_strip(kpi=true, slot=text)"#,
        "lg:grid-cols-4",
    ),
    (
        "sticky-action",
        "sticky_action",
        r#"sticky_action(slot=text)"#,
        "data-sticky-action",
    ),
    (
        "sync-strip",
        "sync_strip",
        "sync_strip()",
        "data-sync-refresh",
    ),
    (
        "table/index",
        "table",
        r#"table(flush=true, wrapClass="overflow-auto", slot=text)"#,
        "<table",
    ),
    ("table/td", "td", r#"td(slot=text)"#, "<td"),
    ("table/th", "th", r#"th(slot=text)"#, "scope=\"col\""),
    ("table/tr", "tr", r#"tr(slot=text)"#, "<tr"),
    (
        "textarea",
        "textarea",
        r#"textarea(attrs={"name":"note"}, slot=text)"#,
        "name=\"note\"",
    ),
    (
        "toast-host",
        "toast_host",
        "toast_host(guest=true)",
        "id=\"notice-host\"",
    ),
    (
        "view-tab",
        "view_tab",
        r#"view_tab(active=true, slot="Detail")"#,
        "aria-selected=\"true\"",
    ),
    (
        "view-tabs",
        "view_tabs",
        r#"view_tabs(underline=true, slot=text)"#,
        "overflow-x-auto",
    ),
];

fn copy_views(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_views(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

fn app() -> Application {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().to_owned();
    let views = root.join("resources/views");
    copy_views(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/views"),
        &views,
    );

    let build = root.join("public/build");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("manifest.json"),
        json!({
            "resources/css/app.css": { "file": "assets/app-test.css", "isEntry": true },
            "resources/js/app.js": { "file": "assets/app-test.js", "isEntry": true }
        })
        .to_string(),
    )
    .unwrap();

    let mut components = String::from(
        r#"{% from "components/icon.html" import icon %}
{% from "components/data/icons.html" import iconPaths %}
{% from "components/data/sections.html" import shell_map %}
<span data-icon-count="{{ iconPaths|length }}">{{ shell_map.sections.akademik.label }}</span>
"#,
    );
    for (path, name, invocation, _) in COMPONENTS {
        use std::fmt::Write;
        writeln!(
            components,
            r#"{{% from "components/{path}.html" import {name} %}}<div data-component="{path}">{{{{ {invocation} }}}}</div>"#
        )
        .unwrap();
    }
    components.push_str(
        r#"<div id="empty-icon">{{ icon("not-an-icon")|trim }}</div>
{% from "components/breadcrumb.html" import breadcrumb %}
<div id="empty-breadcrumb">{{ breadcrumb(items=[])|trim }}</div>
{% from "components/sync-strip.html" import sync_strip %}
<div id="without-refresh">{{ sync_strip(refresh=false) }}</div>
"#,
    );
    fs::write(views.join("test_components.html"), components).unwrap();

    fs::write(
        views.join("test_app.html"),
        r#"{% extends "layouts/app.html" %}
{% set route_name = "class.show" %}
{% block title %}Detail Kelas{% endblock %}
{% block page_id %}class-detail{% endblock %}
{% block content %}<main id="test-content"><form>{{ csrf_field() }}</form></main>{% endblock %}
{% block scripts %}<script id="test-script"></script>{% endblock %}
"#,
    )
    .unwrap();
    fs::write(
        views.join("test_legal.html"),
        r#"{% extends "legal/layout.html" %}
{% set route_name = "legal.privacy" %}
{% set summary = "Ringkasan kebijakan" %}
{% block heading %}Privasi{% endblock %}
{% block legal_content %}<p id="test-legal">Kebijakan</p>{% endblock %}
"#,
    )
    .unwrap();

    app::testing::configure()
        .with_config(move |config, _| config.app.base_path.clone_from(&root))
        .with_services(move |services| {
            services.instance(temporary);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/test-components", component_view);
                route.get("/test-app", app_view);
                route.get("/test-guest", guest_view);
                route.get("/test-legal", legal_view);
                route.get("/test-core/{template}", core_view);
            });
        })
        .create()
}

async fn component_view() -> View {
    view("test_components", json!({"text": "<b>Sample & text</b>"}))
}

async fn app_view(request: Request) -> laravel::Result<View> {
    Ok(view(
        "test_app",
        json!({
            "campus_base": "https://portal.example.test",
            "session_id": request.session()?.id(),
            "refreshable_datasets": ["profile", "krs"],
            "cache_owner": "opaque-owner"
        }),
    ))
}

async fn guest_view() -> View {
    view(
        "layouts.guest",
        json!({"campus_base": "https://portal.example.test"}),
    )
}

async fn legal_view() -> View {
    view(
        "test_legal",
        json!({"campus_base": "https://portal.example.test"}),
    )
}

async fn core_view(request: Request) -> laravel::Result<String> {
    let template = request.path().trim_start_matches("/test-core/");
    let variant = request.uri().query();
    let mut context = json!({
        "campus_base": "https://portal.example.test",
        "session_id": request.session()?.id(),
        "refreshable_datasets": ["profile", "krs"],
        "cache_owner": "opaque-owner",
        "id": "42",
        "dosenId": "lecturer-2",
        "courseId": "course-3",
        "meetingId": "meeting-7",
        "coursesId": "course-3",
        "dashboard_date": "Senin, 18 Mei 2026",
        "tab": if variant == Some("history") { "riwayat" } else { "semester" },
        "demoSignInUrl": (variant == Some("demo")).then_some("/demo/login"),
        "sessionUnchecked": variant == Some("unchecked"),
        "dataset": "grades",
        "label": "Nilai (KHS)",
        "paramsHash": "ab12",
        "printed_at": "2026-05-18T05:00:00Z",
        "version": {
            "id": 12,
            "subject": "Semester 2",
            "status": "suspect",
            "seen_count": 3,
            "first_seen_at": "2026-05-17T05:00:00Z",
            "last_seen_at": null,
            "content_hash": "0123456789abcdefabcdef",
            "findings": [{"message": "Perubahan tidak biasa"}],
        },
        "baseline": (variant != Some("no-baseline")).then(|| json!({
            "first_seen_at": "2026-05-16T05:00:00Z",
        })),
        "diff": {
            "changes": [{"path": "Nilai", "old": null, "new": "A"}],
            "total": 2,
            "truncated": true,
        },
        "entries": {"changes": [{"path": "Semester", "new": "Genap"}]},
        "sandbox_session": variant == Some("sandbox"),
        "portalThesisUrl": if variant == Some("invalid-portal") {
            "about:blank"
        } else {
            "https://portal.example.test/thesis"
        },
    });
    if variant == Some("no-course") {
        let context = context.as_object_mut().unwrap();
        context.remove("courseId");
        context.remove("dosenId");
        context.remove("coursesId");
    }
    if variant == Some("providers") {
        context["notebookAi"] = json!({
            "label": "Gemini dan Contoh",
            "label_en": "Gemini and Example",
            "processors": [
                {"driver": "gemini", "label": "Gemini", "free_tier": true},
                {"driver": "example", "label": "Contoh", "free_tier": false},
            ],
            "past_processors": ["Penyedia sebelumnya"],
        });
    }

    Ok(view(template, context).render()?.to_string())
}

fn html_templates(directory: &Path, root: &Path, templates: &mut Vec<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            html_templates(&path, root, templates);
        } else if path.extension().is_some_and(|ext| ext == "html") {
            let template = path
                .strip_prefix(root)
                .unwrap()
                .with_extension("")
                .components()
                .map(|part| part.as_os_str().to_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                .join(".");
            templates.push(template);
        }
    }
}

#[laravel::test(app = app)]
async fn every_html_template_compiles_and_renders(app: Application) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/views");
    let mut templates = Vec::new();
    html_templates(&root, &root, &mut templates);
    templates.sort_unstable();
    assert!(!templates.is_empty());

    for template in templates {
        let response = app.get(format!("/test-core/{template}")).await;
        assert_eq!(response.status(), 200, "{template}: {}", response.text());
    }
}

#[laravel::test(app = app)]
async fn remaining_pages_render_their_shells_and_mount_points(app: Application) {
    for (template, page_id) in REMAINING_PAGES {
        let response = app.get(format!("/test-core/{template}")).await;
        assert_eq!(response.status(), 200, "{template}: {}", response.text());
        response.assert_see_html(&format!(r#"data-page="{page_id}""#));
        response.assert_see_html("app-test.js");
        response.assert_see_html("app-test.css");
    }
}

#[laravel::test(app = app)]
async fn legal_pages_render_summaries_and_optional_metadata(app: Application) {
    let privacy = app.get("/test-core/legal.privacy").await;
    privacy.assert_ok();
    privacy.assert_see_html(r#"<p class="mt-1 text-sm text-ink-muted">Data apa yang diproses WeCIC, ke mana dikirim, berapa lama disimpan, dan cara menghapusnya.</p>"#);
    privacy.assert_see_html(r#"<p class="mt-3 text-xs text-ink-subtle">Berlaku sejak 20 November 2026 · Terakhir diperbarui 23 November 2026 · https://wecic.rizqis.com/privasi</p>"#);

    let support = app.get("/test-core/legal.support").await;
    support.assert_ok();
    support.assert_see_html(r#"<p class="mt-1 text-sm text-ink-muted">Jawaban untuk pertanyaan yang sering muncul, dan cara menghubungi pengembang.</p>"#);
    support.assert_dont_see_html(r#"<p class="mt-3 text-xs text-ink-subtle">"#);

    let deletion = app.get("/test-core/legal.data-deletion").await;
    deletion.assert_ok();
    deletion.assert_see_html(r#"<p class="mt-1 text-sm text-ink-muted">Cara menghapus akun WeCIC beserta semua data yang disimpan server WeCIC untukmu.</p>"#);
    deletion.assert_dont_see_html(r#"<p class="mt-3 text-xs text-ink-subtle">"#);

    let layout = app.get("/test-core/legal.layout").await;
    layout.assert_ok();
    layout.assert_dont_see_html(r#"<p class="mt-1 text-sm text-ink-muted">"#);
    layout.assert_dont_see_html(r#"<p class="mt-3 text-xs text-ink-subtle">"#);
}

#[laravel::test(app = app)]
async fn remaining_pages_preserve_dynamic_archive_legal_and_portal_content(app: Application) {
    let print = app
        .get("/test-core/archive.print")
        .with_session(json!({"campus_user_info": {"nama": "Mahasiswa", "nim": "NIM-1"}}))
        .await;
    print.assert_ok();
    print.assert_see_html("Mahasiswa");
    print.assert_see_html("NIM-1");
    print.assert_see_html("18 Mei 2026, 12:00");
    print.assert_see_html("Perubahan tidak biasa");
    print.assert_see_html("data-diff-truncated");
    print.assert_see_html("0123456789abcdef");

    let no_baseline = app.get("/test-core/archive.print?no-baseline").await;
    no_baseline.assert_ok();
    no_baseline.assert_dont_see_html("archive-print-diff-title");
    no_baseline.assert_see_html("Genap");

    let history = app.get("/test-core/archive.show").await;
    history.assert_ok();
    history.assert_see_html("Riwayat Nilai (KHS)");
    history.assert_see_html(r#"paramsHash: "ab12""#);

    let support = app.get("/test-core/legal.support?providers").await;
    support.assert_ok();
    support.assert_see_html("Gemini tingkat gratis");
    let deletion = app.get("/test-core/legal.data-deletion?providers").await;
    deletion.assert_ok();
    deletion.assert_see_html("Penyedia sebelumnya");
    let privacy = app.get("/test-core/legal.privacy?providers").await;
    privacy.assert_ok();
    privacy.assert_see_html("Gemini dan Contoh");

    let skkm = app.get("/test-core/skkm.index").await;
    skkm.assert_ok();
    skkm.assert_see_html("Tambah SKKM di portal");
    let sandbox = app.get("/test-core/skkm.index?sandbox").await;
    sandbox.assert_ok();
    sandbox.assert_dont_see_html("Tambah SKKM di portal");

    let thesis = app.get("/test-core/thesis.index").await;
    thesis.assert_ok();
    thesis.assert_see_html(r#"href="https://portal.example.test/thesis""#);
    let invalid_portal = app.get("/test-core/thesis.index?invalid-portal").await;
    invalid_portal.assert_ok();
    invalid_portal.assert_dont_see_html(r#"href="about:blank""#);
}

#[laravel::test(app = app)]
async fn core_pages_render_with_their_widgets_and_scripts(app: Application) {
    for (template, marker) in CORE_PAGES {
        let response = app.get(format!("/test-core/{template}")).await;
        assert_eq!(response.status(), 200, "{template}: {}", response.text());
        response.assert_see_html(marker);
        response.assert_see_html("app-test.js");
        response.assert_see_html("app-test.css");
    }
}

#[laravel::test(app = app)]
async fn core_pages_preserve_optional_context_and_form_hooks(app: Application) {
    let login = app.get("/test-core/auth.login").await;
    login.assert_ok();
    login.assert_see_html(r#"name="csrf-token""#);
    login.assert_see_html("window.portalApp?.forgetEndedSession()");
    login.assert_dont_see_html(r#"id="demo-login-form""#);

    let demo = app.get("/test-core/auth.login?demo").await;
    demo.assert_ok();
    demo.assert_see_html(r#"id="demo-login-form""#);
    demo.assert_see_html(r#"action="/demo/login""#);
    demo.assert_see_html(r#"name="_token""#);

    let unchecked = app.get("/test-core/auth.login?unchecked").await;
    unchecked.assert_ok();
    unchecked.assert_dont_see_html("window.portalApp?.forgetEndedSession()");

    let password = app.get("/test-core/auth.password").await;
    password.assert_ok();
    password.assert_see_html(r#"name="csrf-token""#);

    let history = app.get("/test-core/academic.krs?history").await;
    history.assert_ok();
    let history_html = history.text();
    let section = history_html
        .split_once(r#"id="krs-panel-semester""#)
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .0;
    assert!(section.split_whitespace().any(|attr| attr == "hidden"));

    let class = app.get("/test-core/classes.show?no-course").await;
    class.assert_ok();
    class.assert_see_html(r#"data-outbox-match="class:42""#);
    class.assert_see_html("const courseId = null;");

    let meeting = app.get("/test-core/meetings.show?no-course").await;
    meeting.assert_ok();
    meeting.assert_see_html("const coursesId = null;");
}

#[laravel::test(app = app)]
async fn all_components_render_with_the_framework_view_engine(app: Application) {
    let response = app.get("/test-components").await;
    response.assert_ok();
    let html = response.text();

    for (path, _, _, expected) in COMPONENTS {
        let marker = format!("data-component=\"{path}\">");
        let (_, remainder) = html.split_once(&marker).unwrap();
        let fragment = remainder
            .split_once("data-component=")
            .map_or(remainder, |(fragment, _)| fragment);
        assert!(
            fragment.contains(expected),
            "{path}: expected {expected}: {fragment}"
        );
    }

    response
        .assert_see_html("data-icon-count=")
        .assert_see_html(">Akademik</span>")
        .assert_see_html("&lt;b&gt;Sample &amp; text&lt;/b&gt;")
        .assert_dont_see_html("<b>Sample")
        .assert_see_html(r#"<div id="empty-icon"></div>"#)
        .assert_see_html(r#"<div id="empty-breadcrumb"></div>"#)
        .assert_see_in_order(&["KRS &amp; Perwalian", "Nilai", "Transkrip"]);
    let (_, without_refresh) = html.split_once("id=\"without-refresh\"").unwrap();
    assert!(!without_refresh.contains("data-sync-refresh"));
}

#[laravel::test(app = app)]
async fn app_layout_preserves_navigation_session_and_mount_points(app: Application) {
    let response = app.get("/test-app").await;
    response
        .assert_ok()
        .assert_see_html("<title>Detail Kelas</title>")
        .assert_see_html(r#"data-auth="required" data-page="class-detail""#)
        .assert_see_html(r#"data-refreshable-datasets="profile,krs""#)
        .assert_see_html(r#"data-cache-owner="opaque-owner""#)
        .assert_see_html(r#"data-sidebar-active-context="kuliah""#)
        .assert_see_html(r#"data-qr-scanner-video"#)
        .assert_see_html(r#"<main id="test-content">"#)
        .assert_see_html(r#"<script id="test-script"></script>"#)
        .assert_see_html("/build/assets/app-test.css")
        .assert_see_html("/build/assets/app-test.js")
        .assert_see_html("navigator.serviceWorker.register('/sw.js')")
        .assert_dont_see_html("data-portal-offline-banner");

    let html = response.text();
    let (_, token_markup) = html.split_once(r#"name="csrf-token" content=""#).unwrap();
    let (token, _) = token_markup.split_once('"').unwrap();
    assert!(!token.is_empty());
    response.assert_see_html(&format!(r#"name="_token" value="{token}""#));

    app.get("/test-app")
        .with_session(json!({"campus_offline": true, "campus_offline_reconnect": "manual"}))
        .await
        .assert_ok()
        .assert_see_html(r#"data-portal-offline="1""#)
        .assert_see_html("data-portal-offline-banner")
        .assert_see_html("Keluar lalu masuk lagi saat portal kampus sudah bisa diakses.");
}

#[laravel::test(app = app)]
async fn guest_and_legal_layouts_render_nested_blocks(app: Application) {
    app.get("/test-guest")
        .await
        .assert_ok()
        .assert_see_html(r#"data-auth="guest" data-page="guest""#)
        .assert_see_html(r#"id="notice-host""#)
        .assert_see_html("/build/assets/app-test.js")
        .assert_dont_see_html("data-app-shell");

    app.get("/test-legal")
        .await
        .assert_ok()
        .assert_see_html("Aplikasi unofficial")
        .assert_see_html(">Privasi</h1>")
        .assert_see_html("Ringkasan kebijakan")
        .assert_see_html("aria-current=\"page\"")
        .assert_see_html(r#"<p id="test-legal">Kebijakan</p>"#)
        .assert_dont_see_html("data-app-shell");
}

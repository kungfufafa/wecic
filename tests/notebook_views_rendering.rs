use std::fs;
use std::path::Path;

use laravel::Application;
use laravel::http::Request;
use laravel::testing::prelude::*;
use laravel::view::view;
use scraper::{Html, Selector};
use serde_json::json;

const SHOW_PARTIALS: &[(&str, &str)] = &[
    ("setup", "const notebookId = 42;"),
    ("markdown", "const citationButton ="),
    ("messages", "const contextLine ="),
    ("notes", "const quizPractice ="),
    ("sources", "const renderContextBar ="),
    ("load", "const renderHeader ="),
    ("ask", "const addSources ="),
    ("studio", "const STUDIO_DIFFICULTIES ="),
    ("feedback", "const FEEDBACK_MODES ="),
    ("meeting-picker", "const openMeetingPicker ="),
    ("controls", "const setTab ="),
    ("source-viewer", "const SOURCE_VIEWER_CITED ="),
    ("clicks", "const target = event.target instanceof Element"),
    ("add-sources", "const used = new Set"),
    ("header-buttons", "window.prompt('Judul baru notebook'"),
    ("consent", "const saveAiConsent ="),
    ("start", "app.registerSyncHandler('notebook-show'"),
];

fn copy_views(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let output = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_views(&entry.path(), &output);
        } else {
            fs::copy(entry.path(), output).unwrap();
        }
    }
}

fn app() -> Application {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().to_owned();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/views");
    for directory in ["notebook", "layouts", "components"] {
        copy_views(
            &source.join(directory),
            &root.join("resources/views").join(directory),
        );
    }
    let build = root.join("public/build");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("manifest.json"),
        json!({
            "resources/css/app.css": {"file": "assets/notebook-test.css", "isEntry": true},
            "resources/js/app.js": {"file": "assets/notebook-test.js", "isEntry": true}
        })
        .to_string(),
    )
    .unwrap();

    app::testing::configure()
        .with_config(move |config, _| config.app.base_path.clone_from(&root))
        .with_services(move |services| {
            services.instance(temporary);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/render-notebook/{template}", render_notebook);
            });
        })
        .create()
}

async fn render_notebook(request: Request) -> laravel::Result<String> {
    let template = request.path().trim_start_matches("/render-notebook/");
    let variant = request.uri().query();
    let mut context = json!({
        "campus_base": "https://portal.example.test",
        "session_id": request.session()?.id(),
        "notebookId": 42,
    });
    if variant != Some("unknown") {
        context["notebookAi"] = json!({
            "driver": "gemini",
            "label": "Gemini dan Contoh",
            "processors": [
                {"driver": "gemini", "label": "Gemini", "free_tier": true},
                {"driver": "example", "label": "Contoh", "free_tier": true},
                {"driver": "anthropic", "label": "Claude", "free_tier": false},
            ],
            "key_setting": "GEMINI_API_KEY",
            "model_settings": ["GEMINI_MODEL", "GEMINI_EMBEDDING_MODEL"],
            "own_settings": variant == Some("own"),
            "consent_key": if variant == Some("escape") { "</script><script>alert(1)</script>" } else { "gemini+example" },
        });
    }

    Ok(view(format!("notebook.{template}"), context)
        .render()?
        .to_string())
}

async fn render(app: &Application, template: &str) -> String {
    let response = app.get(format!("/render-notebook/{template}")).await;
    assert_eq!(response.status(), 200, "{template}: {}", response.text());
    response.text().to_string()
}

fn assert_elements(html: &str, selectors: &[&str]) {
    let doc = Html::parse_document(html);
    for selector in selectors {
        assert!(
            doc.select(&Selector::parse(selector).unwrap())
                .next()
                .is_some(),
            "Missing {selector}"
        );
    }
}

#[laravel::test(app = app)]
async fn notebook_index_preserves_creation_review_and_ai_status_hooks(app: Application) {
    let html = render(&app, "index").await;
    assert_elements(
        &html,
        &[
            r#"body[data-page="notebook-index"][data-auth="required"]"#,
            r#"meta[name="csrf-token"][content]:not([content=""])"#,
            r#"link[href$="/build/assets/notebook-test.css"]"#,
            r#"script[src$="/build/assets/notebook-test.js"]"#,
            r#"a#notebook-review-link[href$="/notebook/ulasan"] #notebook-review-due[aria-hidden="true"]"#,
            r#"#notebook-courses-count[data-slot="section-count"]"#,
            r#"#notebook-list-count[data-slot="section-count"]"#,
            r#"form#notebook-create-form input#notebook-title[name="title"][required][maxlength="120"]"#,
            r#"form#notebook-create-form select#notebook-course[name="course_key"]"#,
            r#"form#notebook-create-form button[type="submit"]"#,
            r#"[data-ai-status-banner="missing_key"] a[href$="/notebook/pengaturan-ai"]"#,
        ],
    );
    assert!(html.contains("GEMINI_MODEL atau GEMINI_EMBEDDING_MODEL"));
    assert!(html.contains("kunci API Gemini di server WeCIC ditolak"));
    assert!(html.contains("app.request('/api/notebooks')"));
    assert!(!html.contains("data-sync-refresh"));

    let own = render(&app, "index?own").await;
    assert!(own.contains("Kunci API Gemini milikmu ditolak"));
    assert!(own.contains("Pengaturan model atau alamat AI milikmu ditolak"));
    assert!(
        render(&app, "index?unknown")
            .await
            .contains("NOTEBOOK_AI_PROVIDER")
    );
}

#[laravel::test(app = app)]
async fn notebook_review_preserves_card_and_undo_hooks(app: Application) {
    let html = render(&app, "review").await;
    assert_elements(
        &html,
        &[
            r#"body[data-page="notebook-review"]"#,
            r#"#review-progress[role="status"][aria-live="polite"]"#,
            r#"#review-card[aria-busy="true"][aria-labelledby="review-card-front"] .w-40"#,
            "#review-undo[hidden] button[data-review-undo]",
            "#review-keys",
        ],
    );
    assert!(html.contains("app.request('/api/notebooks/review?limit=50')"));
}

#[laravel::test(app = app)]
async fn notebook_ai_settings_preserve_provider_forms_and_actions(app: Application) {
    let html = render(&app, "ai-settings").await;
    assert_elements(
        &html,
        &[
            r#"body[data-page="notebook-ai-settings"]"#,
            r#"form#form-ai-settings[method="post"][autocomplete="off"]"#,
            r#"fieldset#ai-provider-options[inert][aria-busy="true"]"#,
            r#"#ai-panel-openai input#openai_base_url[type="url"][aria-describedby="openai_base_url-hint openai_base_url-error"]"#,
            "#ai-panel-openai #openai_model",
            r#"button#btn-save-ai-settings[type="submit"][disabled]"#,
            r#"aside[aria-label="Pengaturan server"] #btn-clear-ai-settings[hidden]"#,
        ],
    );
    for provider in ["gemini", "anthropic", "openai"] {
        assert_elements(
            &html,
            &[
                &format!(
                    r#"input[name="provider"][value="{provider}"][aria-controls="ai-panel-{provider}"]"#
                ),
                &format!(
                    r#"#ai-panel-{provider}[hidden] input#{provider}_api_key[type="password"]"#
                ),
                &format!(
                    r#"button[data-password-toggle][data-target="{provider}_api_key"][aria-pressed="false"] svg"#
                ),
                &format!(r#"[data-key-remove="{provider}"]"#),
            ],
        );
    }
    assert!(html.contains(r#"const LABELS = {"gemini":"Google Gemini","anthropic":"Anthropic Claude","openai":"OpenAI-compatible"};"#));
    assert!(html.contains("app.request('/api/ai-settings')"));
}

#[laravel::test(app = app)]
async fn notebook_show_preserves_panels_consent_and_script_order(app: Application) {
    let html = render(&app, "show").await;
    assert_elements(
        &html,
        &[
            r#"body[data-page="notebook-show"] h1 #notebook-title"#,
            "p#notebook-meta",
            r#"#notebook-tabs[role="tablist"] button[data-notebook-tab="chat"][aria-selected="true"].border-b-2"#,
            r#"section[data-notebook-panel="sources"] #notebook-sources[aria-busy="true"]"#,
            r#"section[data-notebook-panel="chat"] #notebook-ask-form #notebook-question[required]"#,
            r#"#notebook-ask-mode button[data-ask-mode="answer"][aria-pressed="true"]"#,
            r#"section[data-notebook-panel="studio"] #notebook-notes"#,
            r#"#notebook-ai-consent[role="region"] [data-ai-provider="gemini"]"#,
        ],
    );
    assert!(html.contains("WeCIC memakai layanan Gemini tingkat gratis"));
    assert!(html.contains("WeCIC memakai layanan Contoh tingkat gratis"));
    assert!(!html.contains("WeCIC memakai layanan Claude tingkat gratis"));
    assert!(html.contains(r#"aiProviderLabel: "Gemini dan Contoh","#));
    assert!(html.contains(r#"aiConsentKey: "gemini+example","#));

    let doc = Html::parse_document(&html);
    let script = doc
        .select(&Selector::parse("script:not([src])").unwrap())
        .map(|element| element.text().collect::<String>())
        .find(|script| script.contains("const notebookId ="))
        .unwrap();
    let mut rest = script.as_str();
    for &(name, marker) in SHOW_PARTIALS {
        rest = rest
            .split_once(marker)
            .unwrap_or_else(|| panic!("{name} missing or out of order"))
            .1;
    }
    assert!(script.contains(
        r#"const ASK_MODES = {"answer":"Jawab langsung","tutor":"Mode tutor","ringkas":"Ringkas"};"#
    ));

    let escaped = render(&app, "show?escape").await;
    assert!(escaped.contains(
        r#"aiConsentKey: "\u003c/script\u003e\u003cscript\u003ealert(1)\u003c/script\u003e","#
    ));
    assert!(!escaped.contains("<script>alert(1)</script>"));
}

#[laravel::test(app = app)]
async fn every_notebook_show_partial_renders_independently(app: Application) {
    for &(name, marker) in SHOW_PARTIALS {
        let script = render(&app, &format!("show.scripts.{name}")).await;
        assert!(script.contains(marker), "{name}: {marker}");
        assert!(!script.contains("{%"), "{name}: unexpected template syntax");
    }
}

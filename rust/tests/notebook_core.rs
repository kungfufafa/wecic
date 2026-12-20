use app::config::notebook::NotebookConfig;
use app::config::services::ServicesConfig;
use app::notebook::ai::{
    AiError, AiProviders, AiRequest, ConfigurationProblem, Message, Part, Provider, Stop,
};
use app::notebook::documents::{SourceError, SourcePage, SourceReader, SourceType};
use app::notebook::review::{
    DEFAULT_EASE, Grade, OutputKind, ReviewCard, ReviewDeck, ReviewOutput, ReviewTime, Schedule,
    SchedulingState, preview, schedule,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::TimeDelta;
use laravel::Application;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DIGITAL: &[u8] = include_bytes!("fixtures/notebook/born-digital.pdf");
const SCAN: &[u8] = include_bytes!("fixtures/notebook/scanned.pdf");
const LOST_SPACING: &[u8] = include_bytes!("fixtures/notebook/lost-spacing.pdf");
const DOCX: &[u8] = include_bytes!("fixtures/notebook/paragraphs.docx");
const PPTX: &[u8] = include_bytes!("fixtures/notebook/slides.pptx");
const PNG: &[u8] = include_bytes!("fixtures/notebook/pixel.png");

fn app() -> Application {
    app::testing::create()
}

fn settings(app: &Application, server: &MockServer) -> (NotebookConfig, ServicesConfig) {
    let notebook = app.config().section::<NotebookConfig>().clone();
    let mut services = app.config().section::<ServicesConfig>().clone();
    services.gemini.base_url = format!("{}/v1beta", server.uri());
    services.gemini.model = "flash".into();
    services.gemini.key = Some("mock-gemini".into());
    services.gemini.retry_delay_ms = 0;
    services.anthropic.base_url = server.uri();
    services.anthropic.model = "claude".into();
    services.anthropic.key = Some("mock-claude".into());
    services.anthropic.retry_delay_ms = 0;
    services.openai_compatible.base_url = format!("{}/v1", server.uri());
    services.openai_compatible.model = Some("compatible".into());
    services.openai_compatible.key = Some("mock-openai".into());
    services.openai_compatible.retry_delay_ms = 0;
    (notebook, services)
}

fn request() -> AiRequest {
    AiRequest {
        messages: vec![Message::user(vec![Part::Text("Halo".into())])],
        ..AiRequest::default()
    }
}

fn gemini_reply(text: &str, reason: &str) -> Value {
    json!({
        "candidates": [{"finishReason": reason, "content": {"parts": [
            {"text": "hidden", "thought": true}, {"text": text}
        ]}}],
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 3, "thoughtsTokenCount": 5}
    })
}

#[laravel::test(app = app)]
async fn gemini_uses_native_schema_thinking_and_grows_truncated_answers(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, services) = settings(&app, &server);
    notebook.thinking_budget = Some(20);
    let providers = AiProviders::new(&notebook, &services).unwrap();
    assert_eq!(providers.chat().provider(), Provider::Gemini);
    let mut expected = json!({
        "systemInstruction": {"parts": [{"text": "Tutor"}]},
        "contents": [{"role": "model", "parts": [{"text": "Earlier"}]},
            {"role": "user", "parts": [{"text": "Halo"}]}],
        "generationConfig": {"temperature": 0.0, "maxOutputTokens": 120,
            "thinkingConfig": {"thinkingBudget": 20}, "responseMimeType": "application/json",
            "responseSchema": {"type": "OBJECT", "properties": {
                "items": {"type": "ARRAY", "items": {"type": "STRING"}}
            }}}
    });
    let endpoint = "/v1beta/models/flash:generateContent";
    Mock::given(method("POST"))
        .and(path(endpoint))
        .and(header("x-goog-api-key", "mock-gemini"))
        .and(body_json(&expected))
        .respond_with(ResponseTemplate::new(200).set_body_json(gemini_reply("", "MAX_TOKENS")))
        .expect(1)
        .mount(&server)
        .await;
    expected["generationConfig"]["maxOutputTokens"] = json!(245);
    Mock::given(method("POST"))
        .and(path(endpoint))
        .and(body_json(expected))
        .respond_with(ResponseTemplate::new(200).set_body_json(gemini_reply("  lengkap ", "STOP")))
        .expect(1)
        .mount(&server)
        .await;
    let result = providers.chat().generate(&AiRequest {
        messages: vec![Message::assistant("Earlier"), request().messages.remove(0)],
        system: Some("Tutor".into()),
        temperature: Some(0.0),
        max_output_tokens: Some(100),
        json_schema: Some(json!({"type":"object","additionalProperties":false,"properties":{"items":{"type":"array","items":{"type":"string"}}}})),
        ..AiRequest::default()
    }).await.unwrap();
    assert_eq!(result.text, "lengkap");
    assert_eq!(result.stop, Stop::End);
    assert_eq!(
        (
            result.input_tokens,
            result.output_tokens,
            result.thoughts_tokens
        ),
        (Some(10), Some(3), Some(5))
    );
}

#[laravel::test(app = app)]
async fn anthropic_joins_turns_and_sends_file_blocks_without_prefill(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, mut services) = settings(&app, &server);
    notebook.ai.provider = "anthropic".into();
    services.anthropic.effort = Some("high".into());
    services.anthropic.thinking_headroom = Some(100);
    let schema = json!({"type":"object","properties":{"items":{"type":"array","minItems":1,"maxItems":3,"items":{"type":"string"}}}});
    Mock::given(method("POST")).and(path("/v1/messages"))
        .and(header("x-api-key", "mock-claude"))
        .and(header("anthropic-version", services.anthropic.version.as_str()))
        .and(body_json(json!({
            "model": "claude", "max_tokens": 600, "system": "Tutor",
            "output_config": {"effort": "high", "format": {"type":"json_schema","schema":{
                "type":"object","properties":{"items":{"type":"array","items":{"type":"string"}}}
            }}},
            "messages": [{"role":"user","content":[
                {"type":"text","text":"Read"},
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":STANDARD.encode(PNG)}},
                {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":STANDARD.encode(SCAN)}}
            ]}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "content": [{"type":"thinking","text":"hidden"},{"type":"text","text":"Par"},{"type":"text","text":"tial"}],
            "stop_reason": "refusal", "usage": {"input_tokens": 5, "output_tokens": 8}
        }))).expect(2).mount(&server).await;
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let mut query = AiRequest {
        messages: vec![
            Message::assistant("ignore"),
            Message::user(vec![Part::Text("Read".into()), Part::Text(" ".into())]),
            Message::user(vec![
                Part::File {
                    mime: "image/png".into(),
                    bytes: PNG.into(),
                },
                Part::File {
                    mime: "application/pdf".into(),
                    bytes: SCAN.into(),
                },
            ]),
            Message::assistant("no prefill"),
        ],
        system: Some("Tutor".into()),
        max_output_tokens: Some(500),
        temperature: Some(0.8),
        json_schema: Some(schema),
        ..AiRequest::default()
    };
    assert_eq!(
        providers.chat().generate(&query).await,
        Err(AiError::Blocked)
    );
    query.keep_blocked_text = true;
    let result = providers.chat().generate(&query).await.unwrap();
    assert_eq!(
        (result.text.as_str(), result.stop, result.output_tokens),
        ("Partial", Stop::Blocked, Some(8))
    );
}

#[laravel::test(app = app)]
async fn openai_uses_compatibility_modes_and_preserves_usage(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, mut services) = settings(&app, &server);
    notebook.ai.provider = " OpenAI_Compatible ".into();
    services.openai_compatible.image_input = true;
    services.openai_compatible.pdf_input = true;
    services.openai_compatible.structured_output = "json_object".into();
    services.openai_compatible.token_param = "max_tokens".into();
    services.openai_compatible.max_output_tokens = 700;
    services.openai_compatible.send_temperature = false;
    let schema = json!({"type":"object"});
    Mock::given(method("POST")).and(path("/v1/chat/completions")).and(header("authorization", "Bearer mock-openai"))
        .and(body_json(json!({
            "model": "compatible", "max_tokens": 700, "response_format": {"type":"json_object"},
            "messages": [
                {"role":"system","content":format!("Tutor\n\nJawab hanya dengan satu objek JSON (tanpa teks lain dan tanpa blok kode) yang mengikuti JSON Schema ini:\n{schema}")},
                {"role":"assistant","content":"Prior"},
                {"role":"user","content":[
                    {"type":"text","text":"Read"},
                    {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}", STANDARD.encode(PNG))}},
                    {"type":"file","file":{"filename":"dokumen.pdf","file_data":format!("data:application/pdf;base64,{}", STANDARD.encode(SCAN))}}
                ]}
            ]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"finish_reason":"stop","message":{"content":[{"text":"A"},{"text":"B"}]}}],
            "usage":{"completion_tokens":7,"prompt_tokens":4,"completion_tokens_details":{"reasoning_tokens":2}}
        }))).expect(1).mount(&server).await;
    let result = AiProviders::new(&notebook, &services)
        .unwrap()
        .chat()
        .generate(&AiRequest {
            messages: vec![
                Message::assistant("Prior"),
                Message::user(vec![
                    Part::Text("Read".into()),
                    Part::File {
                        mime: "image/png".into(),
                        bytes: PNG.into(),
                    },
                    Part::File {
                        mime: "application/pdf".into(),
                        bytes: SCAN.into(),
                    },
                ]),
            ],
            system: Some("Tutor".into()),
            max_output_tokens: Some(1000),
            temperature: Some(0.8),
            json_schema: Some(schema),
            ..AiRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(result.text, "AB");
    assert_eq!(
        (
            result.input_tokens,
            result.output_tokens,
            result.thoughts_tokens
        ),
        (Some(4), Some(7), Some(2))
    );
}

#[laravel::test(app = app)]
async fn provider_retries_overload_and_uses_fallback_for_unknown_model(app: Application) {
    let server = MockServer::start().await;
    let (notebook, mut services) = settings(&app, &server);
    services.gemini.fallback_model = Some("backup".into());
    Mock::given(path("/v1beta/models/flash:generateContent"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let response = |incoming: &wiremock::Request| {
        assert_eq!(incoming.method.as_str(), "POST");
        ResponseTemplate::new(503)
    };
    let overload = Mock::given(path("/v1beta/models/backup:generateContent"))
        .respond_with(response)
        .with_priority(1)
        .up_to_n_times(1)
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    Mock::given(path("/v1beta/models/backup:generateContent"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(gemini_reply("backup result", "STOP")),
        )
        .with_priority(2)
        .expect(1)
        .mount(&server)
        .await;
    let providers = AiProviders::new(&notebook, &services).unwrap();
    assert_eq!(
        providers.chat().generate(&request()).await.unwrap().model,
        "backup"
    );
    assert!(providers.chat().is_usable().await);
    drop(overload);
}

#[laravel::test(app = app)]
async fn rejected_key_is_remembered_but_request_errors_are_not(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, mut services) = settings(&app, &server);
    services.gemini.fallback_model = Some("backup".into());
    Mock::given(path("/v1beta/models/flash:generateContent"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"error":{"details":[{"reason":"API_KEY_INVALID"}]}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let providers = AiProviders::new(&notebook, &services).unwrap();
    for client in [providers.chat(), providers.ingest()] {
        assert_eq!(
            client.generate(&request()).await,
            Err(AiError::Misconfigured(ConfigurationProblem::Key))
        );
        assert!(!client.is_usable().await);
    }
    let independent = AiProviders::new(&notebook, &services).unwrap();
    assert_eq!(
        independent.chat().generate(&request()).await,
        Err(AiError::Misconfigured(ConfigurationProblem::Key))
    );
    services.gemini.key = Some("replacement-key".into());
    let replacement = AiProviders::new(&notebook, &services).unwrap();
    assert!(replacement.chat().is_usable().await);
    notebook.ai.provider = "openai".into();
    services.openai_compatible.key = None;
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"error":{
            "message":"invalid model context length","code":"context_length_exceeded"
        }})))
        .expect(2)
        .mount(&server)
        .await;
    let providers = AiProviders::new(&notebook, &services).unwrap();
    for _ in 0..2 {
        assert_eq!(
            providers.chat().generate(&request()).await,
            Err(AiError::Rejected)
        );
        assert!(providers.chat().is_usable().await);
    }
}

#[laravel::test(app = app)]
async fn native_openai_schema_and_none_mode_use_the_right_request_format(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, mut services) = settings(&app, &server);
    notebook.ai.provider = "openai".into();
    let schema = json!({"type":"object","additionalProperties":false});
    let query = AiRequest {
        max_output_tokens: Some(20),
        json_schema: Some(schema.clone()),
        ..request()
    };
    let response = json!({"choices":[{"finish_reason":"stop","message":{"content":"{}"}}]});
    let original = Mock::given(path("/v1/chat/completions")).and(body_json(json!({
        "model": "compatible", "max_completion_tokens":20, "messages":[{"role":"user","content":"Halo"}],
        "response_format":{"type":"json_schema","json_schema":{"name":"notebook_output","strict":true,"schema":schema}}
    }))).respond_with(ResponseTemplate::new(200).set_body_json(&response))
        .expect(1).mount_as_scoped(&server).await;
    AiProviders::new(&notebook, &services)
        .unwrap()
        .chat()
        .generate(&query)
        .await
        .unwrap();
    drop(original);
    services.openai_compatible.structured_output = "none".into();
    Mock::given(path("/v1/chat/completions")).and(body_json(json!({
        "model": "compatible", "max_completion_tokens":20, "messages":[
            {"role":"system","content":format!("Jawab hanya dengan satu objek JSON (tanpa teks lain dan tanpa blok kode) yang mengikuti JSON Schema ini:\n{schema}")},
            {"role":"user","content":"Halo"}]
    }))).respond_with(ResponseTemplate::new(200).set_body_json(response)).expect(1).mount(&server).await;
    AiProviders::new(&notebook, &services)
        .unwrap()
        .chat()
        .generate(&query)
        .await
        .unwrap();
}

#[laravel::test(app = app)]
async fn source_reader_extracts_office_pdf_and_text_without_http(app: Application) {
    let server = MockServer::start().await;
    let (notebook, services) = settings(&app, &server);
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let reader = SourceReader::new(&notebook, &providers);
    assert_eq!(
        reader
            .read(DOCX, "application/octet-stream", "materi.DOCX")
            .await
            .unwrap()
            .pages,
        vec![SourcePage {
            page: None,
            text: "Halo & dunia\nélan".into()
        }]
    );
    let slides = reader
        .read(PPTX, "application/octet-stream", "materi.PPTX")
        .await
        .unwrap();
    assert_eq!(
        slides.pages,
        vec![
            SourcePage {
                page: Some(2),
                text: "Materi <awal>".into()
            },
            SourcePage {
                page: Some(10),
                text: "Kesimpulan".into()
            },
        ]
    );
    assert!(!slides.truncated);
    assert!(!reader.needs_model("application/pdf", "", Some(DIGITAL)));
    let pdf = reader.read(DIGITAL, "application/pdf", "").await.unwrap();
    assert_eq!(
        pdf.pages.iter().map(|page| page.page).collect::<Vec<_>>(),
        [Some(1), Some(2)]
    );
    assert!(pdf.pages[0].text.contains("Normalisasi Basis Data"));
    assert!(pdf.pages[1].text.contains("kunci primer"));
    let plain = reader
        .read(
            b" foo\tbar\r\n\r\n\r\n baz ",
            "Text/Plain; charset=UTF-8",
            "",
        )
        .await
        .unwrap();
    assert_eq!(plain.pages[0].text, "foo bar\n\n baz");
    assert_eq!(
        SourceType::detect("text/plain", "slide.PPTX"),
        Some(SourceType::Pptx)
    );
    assert_eq!(
        reader
            .read(b"unknown", "application/octet-stream", "")
            .await,
        Err(SourceError::UnsupportedFormat)
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[laravel::test(app = app)]
async fn source_reader_transcribes_scan_lost_spacing_and_images_with_ingest_provider(
    app: Application,
) {
    let server = MockServer::start().await;
    let (mut notebook, services) = settings(&app, &server);
    notebook.ai.provider = "openai".into();
    notebook.ai.ingest_provider = Some("gemini".into());
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let reader = SourceReader::new(&notebook, &providers);
    assert_eq!(providers.chat().provider(), Provider::OpenAi);
    assert_eq!(reader.model_label(), "Google Gemini");
    assert!(reader.model_is_usable().await);
    for (data, mime) in [
        (SCAN, "application/pdf"),
        (LOST_SPACING, "application/pdf"),
        (PNG, "image/png"),
        (b"broken pdf".as_slice(), "application/pdf"),
    ] {
        let expected = STANDARD.encode(data);
        let matches_file = move |request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            body["generationConfig"]["maxOutputTokens"] == 65536
                && body["contents"][0]["parts"][0]["inlineData"]
                    == json!({"mimeType":mime,"data":expected})
                && body["contents"][0]["parts"][1]["text"]
                    .as_str()
                    .is_some_and(|prompt| prompt.contains("[[HALAMAN n]]"))
        };
        Mock::given(path("/v1beta/models/flash:generateContent"))
            .and(matches_file)
            .respond_with(ResponseTemplate::new(200).set_body_json(gemini_reply(
                " Preambul\n[[halaman 1]] Satu [[HALAMAN 2]] \n [[HALAMAN 3]] Tiga",
                "RECITATION",
            )))
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            reader.needs_model(mime, "", Some(data)),
            "{mime}: {} bytes",
            data.len()
        );
        let result = reader.read(data, mime, "").await.unwrap();
        assert!(result.truncated);
        assert_eq!(
            result.pages,
            vec![
                SourcePage {
                    page: None,
                    text: "Preambul".into()
                },
                SourcePage {
                    page: Some(1),
                    text: "Satu".into()
                },
                SourcePage {
                    page: Some(3),
                    text: "Tiga".into()
                },
            ]
        );
    }
}

#[laravel::test(app = app)]
async fn source_reader_guards_archives_and_unsupported_or_oversize_inputs(app: Application) {
    let server = MockServer::start().await;
    let (mut notebook, services) = settings(&app, &server);
    notebook.ai.provider = "openai".into();
    notebook.uploads.pdf_text_layer = false;
    notebook.uploads.max_unzipped_bytes = 210;
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let reader = SourceReader::new(&notebook, &providers);
    assert_eq!(
        reader.read(DOCX, "", "file.docx").await,
        Err(SourceError::ArchiveTooLarge)
    );
    assert_eq!(
        reader.read(PPTX, "", "file.pptx").await,
        Err(SourceError::ArchiveTooLarge)
    );
    assert_eq!(
        reader.read(b"invalid", "", "file.docx").await,
        Err(SourceError::InvalidArchive)
    );
    assert_eq!(
        reader.read(PPTX, "", "file.docx").await,
        Err(SourceError::MissingDocument)
    );
    assert_eq!(
        reader.unreadable(SCAN, "application/pdf", ""),
        Some(SourceError::Ai(AiError::UnsupportedInput))
    );
    assert_eq!(
        reader.read(PNG, "image/png", "").await,
        Err(SourceError::Ai(AiError::UnsupportedInput))
    );
    assert!(!reader.needs_model("application/pdf", "", Some(DIGITAL)));
    assert_eq!(
        reader
            .read(DIGITAL, "application/pdf", "")
            .await
            .unwrap()
            .pages
            .len(),
        2
    );
    notebook.ai.provider = "anthropic".into();
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let reader = SourceReader::new(&notebook, &providers);
    let large = vec![0; 3_932_161];
    assert_eq!(
        reader.unreadable(&large, "image/png", ""),
        Some(SourceError::ImageTooLarge("3,75".into()))
    );
    assert_eq!(
        reader.read(&large, "image/png", "").await,
        Err(SourceError::ImageTooLarge("3,75".into()))
    );
    assert!(reader.needs_model("application/pdf", "", Some(DIGITAL)));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[laravel::test(app = app)]
async fn empty_blocked_and_exhausted_answers_stay_distinct(app: Application) {
    let server = MockServer::start().await;
    let (notebook, services) = settings(&app, &server);
    let providers = AiProviders::new(&notebook, &services).unwrap();
    let reader = SourceReader::new(&notebook, &providers);
    let endpoint = "/v1beta/models/flash:generateContent";
    for (body, error) in [
        (
            json!({"promptFeedback":{"blockReason":"SAFETY"}}),
            AiError::Blocked,
        ),
        (gemini_reply("", "STOP"), AiError::EmptyAnswer),
        (gemini_reply("", "MAX_TOKENS"), AiError::OutputExhausted),
    ] {
        let active = Mock::given(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        assert_eq!(providers.chat().generate(&request()).await, Err(error));
        drop(active);
    }
    let active = Mock::given(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(gemini_reply("", "MAX_TOKENS")))
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    assert_eq!(
        reader.read(SCAN, "application/pdf", "").await,
        Err(SourceError::TranscriptionTooLong)
    );
    drop(active);
    Mock::given(path(endpoint))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        reader.read(SCAN, "application/pdf", "").await,
        Err(SourceError::TranscriptionRejected)
    );
}

fn now() -> ReviewTime {
    ReviewTime::parse_from_rfc3339("2026-11-23T08:00:00+07:00").unwrap()
}

#[test]
fn first_and_learned_reviews_match_sm2_rules() {
    let card = SchedulingState::default();
    let learned = SchedulingState {
        interval_days: 10,
        reps: 3,
        ..card
    };
    for (grade, first, later, ease) in [
        (Grade::Sulit, 1, 12, 2.35),
        (Grade::Bisa, 1, 25, 2.5),
        (Grade::Mudah, 3, 33, 2.65),
    ] {
        let next = schedule(card, grade, now());
        assert_eq!(
            next.state,
            SchedulingState {
                interval_days: first,
                ease,
                reps: 1,
                lapses: 0
            }
        );
        assert_eq!(next.due_at, now() + TimeDelta::days(i64::from(first)));
        let next = schedule(learned, grade, now());
        assert_eq!(
            next.state,
            SchedulingState {
                interval_days: later,
                ease,
                reps: 4,
                lapses: 0
            }
        );
        assert_eq!(next.due_at, now() + TimeDelta::days(i64::from(later)));
    }
    let times = preview(card, now());
    assert_eq!(
        (times.lagi, times.sulit, times.bisa, times.mudah),
        (10, 1440, 1440, 4320)
    );
}

#[test]
fn again_tracks_lapses_and_intervals_and_ease_are_bounded() {
    let card = SchedulingState {
        interval_days: 10,
        reps: 3,
        lapses: 1,
        ease: 1.4,
    };
    let again = schedule(card, Grade::Lagi, now());
    assert_eq!(again.due_at, now() + TimeDelta::minutes(10));
    assert_eq!(
        again.state,
        SchedulingState {
            interval_days: 0,
            ease: 1.3,
            reps: 0,
            lapses: 2
        }
    );
    assert_eq!(
        schedule(again.state, Grade::Bisa, now())
            .state
            .interval_days,
        1
    );
    assert_eq!(
        schedule(SchedulingState::default(), Grade::Lagi, now())
            .state
            .lapses,
        0
    );
    let mature = SchedulingState {
        interval_days: 300,
        ..card
    };
    assert_eq!(
        schedule(mature, Grade::Mudah, now()).state.interval_days,
        365
    );
    let short = SchedulingState {
        interval_days: 1,
        ease: 1.3,
        ..card
    };
    assert_eq!(schedule(short, Grade::Sulit, now()).state.interval_days, 2);
    assert_eq!(schedule(short, Grade::Mudah, now()).state.interval_days, 3);
}

#[laravel::test(app = app)]
async fn queue_prioritizes_due_reviews_and_honors_daily_budget_across_notebooks(app: Application) {
    let mut config = app.config().section::<NotebookConfig>().clone();
    config.limits.review_new_per_day = 2;
    let now = now();
    let make = |id, offset, first_reviewed_at, suspended| ReviewCard {
        id,
        scheduling: Schedule {
            due_at: now + TimeDelta::minutes(offset),
            state: SchedulingState::default(),
        },
        first_reviewed_at,
        last_reviewed_at: None,
        suspended,
    };
    let yesterday = Some(now - TimeDelta::hours(24));
    let utc_first = ReviewTime::parse_from_rfc3339("2026-11-22T23:00:00+00:00").unwrap();
    let mut cards = vec![
        make(1, -100, None, false),
        make(4, -10, yesterday, false),
        make(3, -10, yesterday, false),
        make(2, -120, None, false),
        make(5, -30, Some(utc_first), true),
        make(6, 50, None, false),
        make(7, 5, None, true),
    ];
    let deck = ReviewDeck::new(&config);
    let queue = deck.queue(&cards, 10, now);
    assert_eq!(
        queue.cards.iter().map(|card| card.id).collect::<Vec<_>>(),
        [3, 4, 2]
    );
    assert_eq!(queue.next_due_at, Some(now + TimeDelta::minutes(50)));
    let counts = queue.counts;
    assert_eq!(
        (
            counts.due,
            counts.reviews,
            counts.new,
            counts.new_today,
            counts.total,
            counts.suspended
        ),
        (3, 2, 1, 1, 7, 2)
    );
    assert_eq!(deck.queue(&cards, 1, now).cards[0].id, 3);
    cards[3].grade(Grade::Lagi, now);
    cards[3].grade(Grade::Bisa, now + TimeDelta::minutes(10));
    assert_eq!(cards[3].first_reviewed_at, Some(now));
    assert_eq!(
        cards[3].last_reviewed_at,
        Some(now + TimeDelta::minutes(10))
    );
    assert_eq!(deck.queue(&cards, 10, now).counts.new, 0);
}

#[laravel::test(app = app)]
async fn imports_missed_quiz_items_with_citations_and_respects_card_capacity(app: Application) {
    let mut config = app.config().section::<NotebookConfig>().clone();
    config.limits.max_review_cards = 2;
    let deck = ReviewDeck::new(&config);
    let content = json!([
        {"question":" First ","options":["Wrong"," Right "],"answer_index":1,"explanation":" Because. ","citations":[2,"1"],"topic":" Basis data "},
        {"question":"Bad"},
        {"question":" Later ","explanation":"Reason"}
    ]).to_string();
    let context = json!({"practice":{"missed":[2,0,2,1,99,-1]},"sources":[{"id":10,"meeting_number":null},{"id":20,"meeting_number":7}]});
    let citations = [
        json!({"n":1,"source_id":10}),
        json!({"n":2,"source_id":20}),
        json!({"n":3,"source_id":30}),
    ];
    let output = ReviewOutput {
        kind: OutputKind::Quiz,
        content: &content,
        context: &context,
        citations: &citations,
    };
    assert_eq!(output.importable_indexes(false), Some(vec![0, 1, 2]));
    let plan = deck.plan_import(&output, &[0, 0, 1, 2], [], 1, now());
    assert_eq!((plan.cards.len(), plan.skipped, plan.full), (1, 2, true));
    let first = &plan.cards[0];
    assert_eq!(
        (first.front.as_str(), first.back.as_str()),
        ("First", "Jawaban: Right\n\nBecause.")
    );
    assert_eq!(first.citations, citations[..2]);
    assert_eq!(first.topic.as_deref(), Some("Basis data"));
    assert_eq!(first.meeting_number, Some(7));
    assert_eq!(first.scheduling.due_at, now());
    assert_eq!(first.scheduling.state.ease, DEFAULT_EASE);
    assert_eq!(
        deck.plan_import(&output, &[0, 2], [0], 1, now()).cards[0].item_index,
        2
    );
}

#[test]
fn flashcard_import_limits_indexes_and_handles_invalid_outputs() {
    let content = json!(vec![json!({"front":"satu","back":"dua"}); 55]).to_string();
    let context = json!({"practice":{"missed":[52,0,52]}});
    let mut output = ReviewOutput {
        kind: OutputKind::Flashcards,
        content: &content,
        context: &context,
        citations: &[],
    };
    assert_eq!(output.importable_indexes(false), Some((0..50).collect()));
    assert_eq!(output.importable_indexes(true), Some(vec![0, 52]));
    output.content = "{}";
    assert_eq!(output.importable_indexes(false), None);
}

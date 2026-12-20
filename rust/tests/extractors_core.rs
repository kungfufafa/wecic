use app::config::portal::PortalConfig;
use app::extractors::{
    ExtractionError, advising, announcement, dashboard, khs, library, portal_context, profile,
};
use chrono::{DateTime, NaiveDate};
use laravel::Application;
use laravel::config::Env;
use serde_json::{Value, json};

const RAW_CONTEXT: &str = include_str!("../../tests/Fixtures/portal/student_dashboard_raw.html");
const CONTEXT: &str = include_str!("../../tests/Fixtures/portal/student_dashboard.html");
const PROFILE: &str = include_str!("../../tests/Fixtures/portal/profile.html");
const ADVISING: &str = include_str!("../../tests/Fixtures/portal/student_advising.html");
const RAW_ADVISING: &str = include_str!("../../tests/Fixtures/portal/student_advising_raw.html");
const LIBRARY: &str = include_str!("../../tests/Fixtures/portal/student_ebook_raw.html");
const DASHBOARD: &str = include_str!("../../tests/Fixtures/portal/sipandai_dashboard.html");
const CREDIT: &str = include_str!("../../tests/Fixtures/portal/student_credit_raw.html");
const LOGIN: &str = r#"<form><input type="password" name="txt_password"></form>"#;

fn app() -> Application {
    app::testing::configure()
        .with_envs([("CAMPUS_BASE_URL", "https://my.cic.ac.id")])
        .create()
}

fn assert_timestamp(timestamp: &Value) {
    let parsed = DateTime::parse_from_rfc3339(timestamp.as_str().unwrap()).unwrap();
    assert_eq!(parsed.offset().local_minus_utc(), 0);
}

#[test]
fn campus_extractors_use_the_configured_host() {
    let base = "https://campus.example.test";
    let app = app::testing::configure()
        .with_envs([("CAMPUS_BASE_URL", base)])
        .create();
    let config = app.config().section::<PortalConfig>();

    let dashboard = RAW_CONTEXT.replace(
        "../files/Panduan_Her-registrasi-KRS_dan_Perwalian.pdf",
        &format!("{base}/portal/files/Panduan_Her-registrasi-KRS_dan_Perwalian.pdf"),
    );
    let context = portal_context::extract(&dashboard, config).unwrap();
    assert!(
        context["guide_links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|guide| { guide["path"] == "files/Panduan_Her-registrasi-KRS_dan_Perwalian.pdf" })
    );

    let advising = RAW_ADVISING.replace(
        "../files/fotostudent/nopic.gif",
        &format!("{base}/portal/files/fotostudent/student.jpg"),
    );
    assert_eq!(
        advising::extract(&advising, config).unwrap()["student"]["photo_path"],
        "files/fotostudent/student.jpg",
    );
    let foreign_photo = advising.replace(base, "https://my.cic.ac.id");
    assert!(advising::extract(&foreign_photo, config).unwrap()["student"]["photo_path"].is_null());

    let profile = profile::extract(
        r#"<div class="card"><img src="/portal/files/fotostudent/student.jpg"></div>"#,
        config,
    )
    .unwrap();
    assert_eq!(
        profile["photo_url"],
        format!("{base}/portal/files/fotostudent/student.jpg")
    );

    let score = include_str!("../../tests/Fixtures/portal/sipandai_score.html");
    assert_eq!(
        khs::extract(score, config).unwrap()["transcript_print_url"],
        format!("{base}/portal/sipandai/views/transcripts/print.php"),
    );

    let announcements = include_str!("../../tests/Fixtures/portal/student_announcement_page1.html");
    assert_eq!(
        announcement::extract(announcements, 1, config).unwrap()["paging"]["next_url"],
        format!("{base}/portal/mahasiswa/?mod=student&act=pengumuman&page=2"),
    );
}

#[test]
fn context_reads_both_dashboards_without_returning_their_forms() {
    let config = PortalConfig::from_env(&Env::default());
    let raw = portal_context::extract(RAW_CONTEXT, &config).unwrap();
    let normalized = portal_context::extract(CONTEXT, &config).unwrap();
    assert_eq!(
        raw["academic_period"],
        json!({
            "label": "T.A 2026/2027 Semester Ganjil", "academic_year": "2026/2027",
            "term": "ganjil", "source": "dashboard",
        })
    );
    assert_eq!(raw["server_date"], "2026-10-20");
    assert_eq!(raw["server_date_label"], "Selasa, 20 Oktober 2026");
    assert_eq!(normalized["server_date"], "2026-10-12");
    assert_eq!(
        raw["guide_links"],
        json!([{
            "label": "Panduan Her-registrasi Online",
            "path": "files/Panduan_Her-registrasi-KRS_dan_Perwalian.pdf",
            "filename": "Panduan_Her-registrasi-KRS_dan_Perwalian.pdf",
        }])
    );
    assert_eq!(
        raw["sidebar_menu"],
        json!([
            {"label": "Dashboard", "href_act": "dashboard"},
            {"label": "Pengumuman", "href_act": "pengumuman"},
            {"label": "Profil Mahasiswa", "href_act": "profile"},
            {"label": "Jadwal Kuliah", "href_act": "course"},
            {"label": "Reg & KRS Online", "href_act": "credit"},
            {"label": "Perwalian", "href_act": "perwalian"},
            {"label": "SiPANDAI", "href_act": null},
            {"label": "SIREKA (SKKM)", "href_act": "skkm"},
            {"label": "SiMASITA", "href_act": "simasita"},
            {"label": "Keuangan", "href_act": "keuangan"},
            {"label": "e-Book", "href_act": "ebook"},
        ])
    );
    let questionnaire = &raw["questionnaire"];
    assert_eq!(questionnaire["available"], true);
    assert_eq!(
        questionnaire["title"],
        "Kuesioner Pemahaman VMTS Untuk Tahun Akademik 2026/2027"
    );
    assert_eq!(questionnaire["academic_year"], "2026/2027");
    assert!(
        questionnaire["description"]
            .as_str()
            .unwrap()
            .starts_with("Silakan saudara mengisi kuesioner pemahaman")
    );
    assert_eq!(questionnaire["details"].as_array().unwrap().len(), 2);
    assert_eq!(
        questionnaire["details"][1],
        "Kegiatan ini dilakukan secara reguler pada awal tahun akademik"
    );
    assert!(raw["notice"].is_null());
    for field in [
        "academic_period",
        "guide_links",
        "questionnaire",
        "notice",
        "sidebar_menu",
    ] {
        assert_eq!(raw[field], normalized[field], "{field}");
    }
    assert_timestamp(&raw["extracted_at"]);
    assert!(!raw.to_string().contains("loginact"));
    assert!(!raw.to_string().contains("kuesioneract"));
}

#[test]
fn context_handles_date_ranges_and_rejects_unusable_guides() {
    let html = r#"
        <div class="navbar"><div class="dropdown-menu">
          <a href="../files/Panduan_Valid.pdf#info"></a>
          <a href="/portal/files/Panduan_Valid.pdf">Duplicate</a>
          <a href="https://outside.test/portal/files/Panduan_Outside.pdf">External</a>
          <a href="https://my.cic.ac.id:443/portal/files/Panduan_Outside.pdf">Port</a>
          <a href="../files/Panduan_Act.php.pdf">Script</a>
          <a href="../files/%252e%252e/Panduan_Encoded.pdf">Double encoding</a>
          <a href="../files/Panduan_Query.pdf?download=1">Query</a>
        </div></div>
        <div class="sidebar"><div class="logo"><a class="simple-text">31 Februari 2026</a></div>
          <marquee>Do not read the sidebar</marquee>
          <ul class="nav"><li><a href="?act=course">Kelas</a></li></ul>
        </div>
        <div class="main-panel"><div class="content">
          <marquee>Bayar 28 s.d. Hari Kamis, 2 Januari 2025, dan 20 Juli sampai 16 Agustus 2026;
          tanggal 2026-08-16 dan 01/09/2026 hingga 03/09/2026. . .</marquee>
        </div></div>
    "#;
    let today = NaiveDate::from_ymd_opt(2026, 9, 3).unwrap();
    let result = portal_context::parse_with_context(html, "https://my.cic.ac.id", today);
    assert!(result["server_date"].is_null());
    assert!(result["server_date_label"].is_null());
    assert_eq!(
        result["questionnaire"],
        json!({
            "available": false, "title": null, "academic_year": null, "description": null, "details": [],
        })
    );
    assert_eq!(
        result["guide_links"],
        json!([{
            "label": "Panduan_Valid.pdf", "path": "files/Panduan_Valid.pdf", "filename": "Panduan_Valid.pdf",
        }])
    );
    assert_eq!(
        result["notice"]["dates"],
        json!([
            "2024-12-28",
            "2025-01-02",
            "2026-07-20",
            "2026-08-16",
            "2026-09-01",
            "2026-09-03"
        ])
    );
    assert_eq!(result["notice"]["is_future"], true);
    assert_eq!(result["notice"]["kind"], "payment");
    assert!(
        result["notice"]["text"]
            .as_str()
            .unwrap()
            .ends_with("03/09/2026.")
    );
    assert_eq!(
        portal_context::parse_academic_period("Portal T. A 2026 / 2027 semester GeNaP"),
        Some(json!({
            "label": "T.A 2026/2027 Semester Genap", "academic_year": "2026/2027", "term": "genap",
        }))
    );
    assert_eq!(
        portal_context::parse_academic_period("Portal T.A 2026/2027").unwrap()["term"],
        Value::Null
    );
    assert_eq!(portal_context::parse_academic_period("Portal"), None);
    let config = PortalConfig::from_env(&Env::default());
    assert_eq!(
        portal_context::extract("", &config),
        Err(ExtractionError::MissingPortalContext)
    );
    assert_eq!(
        portal_context::extract(LOGIN, &config),
        Err(ExtractionError::LoginPage)
    );
}

#[test]
fn profile_retains_portal_fields_and_suppresses_placeholder_photo() {
    let result = profile::extract(PROFILE, &PortalConfig::from_env(&Env::default())).unwrap();
    assert_eq!(
        result["personal_data"],
        json!({
            "program_studi": "SISTEM INFORMASI - S1", "angkatan": "2025", "nim": "20990000001",
            "nama": "Mahasiswa Contoh", "status": "Aktif", "tempat_lahir": "Kota Lahir Contoh",
            "tanggal_lahir": "Senin, 01 Januari 2001", "jenis_kelamin": "Laki-Laki",
        })
    );
    assert_eq!(
        result["contact_data"],
        json!({
            "alamat_rumah": "Jl. Contoh No. 1", "kota": "Kota Contoh", "propinsi": "Jawa Barat",
            "kodepos": "40000", "telp": "", "hp": "081200000000", "email": "mahasiswa@example.test",
        })
    );
    assert_eq!(
        result["education_data"],
        json!({
            "nisn": "-", "tingkat_pendidikan": "", "asal_sekolah": "", "alamat_sekolah": "",
            "kota_sekolah": "", "propinsi_sekolah": "", "negara_sekolah": "", "telp_sekolah": "",
        })
    );
    assert!(result["photo_url"].is_null());
    assert_timestamp(&result["extracted_at"]);
}

#[test]
fn profile_handles_legacy_email_markup_and_missing_tables() {
    let config = PortalConfig::from_env(&Env::default());
    let encoded = "5a373b323b2933292d3b1a393339743b3974333e";
    for attribute in [
        format!("data-cfemail='{encoded}'"),
        format!("href='/cdn-cgi/l/email-protection#{encoded}'"),
        "data-cfemail='jj'".into(),
    ] {
        let html = format!(
            r#"
            <div class="card"><img src="../files/fotostudent/student.jpg"><table class="table"></table></div>
            <div class="card"><table class="table"><tr><td>Alamat Email</td><td>:</td>
              <td><a {attribute}>[email protected]</a></td></tr></table></div>
        "#
        );
        let result = profile::parse(&html, &config);
        let expected = if attribute.contains("jj") {
            "[email protected]"
        } else {
            "mahasiswa@cic.ac.id"
        };
        assert_eq!(result["contact_data"]["email"], expected);
        assert_eq!(result["education_data"], json!([]));
        assert_eq!(
            result["photo_url"],
            "https://my.cic.ac.id/portal/mahasiswa/../files/fotostudent/student.jpg"
        );
    }
    let empty = profile::parse("", &config);
    for field in ["personal_data", "contact_data", "education_data"] {
        assert_eq!(empty[field], json!([]));
    }
    assert!(empty["photo_url"].is_null());
    assert_eq!(
        profile::extract(LOGIN, &config),
        Err(ExtractionError::LoginPage)
    );
}

#[test]
fn advising_reads_raw_and_normalized_rows_in_portal_order() {
    let config = PortalConfig::from_env(&Env::default());
    let raw = advising::extract(RAW_ADVISING, &config).unwrap();
    let normalized = advising::extract(ADVISING, &config).unwrap();
    assert_eq!(raw["found"], true);
    assert_eq!(
        raw["student"],
        json!({
            "photo_path": null, "program": "SISTEM INFORMASI - S1", "cohort": "2025",
            "nim": "20990000001", "name": "Mahasiswa Contoh", "status": "Aktif",
        })
    );
    assert_eq!(
        raw["dpa"],
        json!({
            "name": "Dosen Pembimbing, M.Kom.", "nidn": null, "phone": "081200000000",
            "whatsapp": "6281200000000", "email": "dosen@example.test",
        })
    );
    assert_eq!(
        raw["krs_history"],
        json!([
            {"krs_id": 90004, "academic_year": "2026/2027", "date": "2026-09-14", "semester": 3, "semester_is_regular": true, "semester_label": "Semester 3"},
            {"krs_id": 90003, "academic_year": "2025/2026", "date": "2026-03-02", "semester": 2, "semester_is_regular": true, "semester_label": "Semester 2"},
            {"krs_id": 90002, "academic_year": "2025/2026", "date": "2025-09-22", "semester": 1, "semester_is_regular": true, "semester_label": "Semester 1"},
            {"krs_id": 90001, "academic_year": "2024/2025", "date": "2026-02-23", "semester": "T", "semester_is_regular": false, "semester_label": "Semester T (konversi)"},
        ])
    );
    for field in [
        "student",
        "dpa",
        "latest_semester_number",
        "latest_krs_id",
        "krs_add_action_detected",
    ] {
        assert_eq!(raw[field], normalized[field], "{field}");
    }
    let dates: Vec<_> = normalized["krs_history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["date"])
        .collect();
    assert_eq!(
        dates,
        ["2026-09-23", "2026-03-10", "2025-09-25", "2026-02-27"]
    );
    assert_eq!(raw["latest_krs_id"], 90004);
    assert_eq!(raw["latest_semester_number"], 3);
    assert_eq!(raw["krs_add_action_detected"], false);
    for redacted_field in ["Kota Contoh", "Perempuan", "loginact"] {
        assert!(!raw.to_string().contains(redacted_field));
    }
}

#[test]
fn advising_distinguishes_missing_history_and_an_empty_valid_table() {
    let config = PortalConfig::from_env(&Env::default());
    let empty = advising::parse("", &config);
    assert_eq!(empty["found"], false);
    assert_eq!(empty["krs_history"], json!([]));
    assert!(empty["dpa"].is_null());
    assert!(empty["latest_krs_id"].is_null());
    assert_eq!(
        advising::extract(LOGIN, &config),
        Err(ExtractionError::LoginPage)
    );
    let invalid_history = advising::parse(
        r#"
        <div class="content"><div class="linkadd"><button>Add</button></div>
          <img src="../files/fotostudent/student.jpg">
          <table><tr><td>T.A</td><td>Semester</td><td>Aksi</td></tr>
            <tr><td>2025/2026</td><td>3</td><td><a href="?act=viewkrs&amp;id[]=3">KRS</a></td></tr>
            <tr><td>2025/2026</td><td>4</td><td><a href="?act=viewkrs&amp;id=0">KRS</a></td></tr>
          </table>
        </div>
    "#,
        &config,
    );
    assert_eq!(invalid_history["found"], true);
    assert_eq!(invalid_history["krs_history"], json!([]));
    assert_eq!(invalid_history["krs_add_action_detected"], true);
    assert_eq!(
        invalid_history["student"]["photo_path"],
        "files/fotostudent/student.jpg"
    );
}

#[laravel::test(app = app)]
async fn library_preserves_card_order_and_falls_back_to_application_config(app: Application) {
    let config = app.config().section::<PortalConfig>();
    let data = library::extract(LIBRARY, config).unwrap();
    assert_eq!(data["source"], "portal");
    assert_eq!(data["found"], true);
    let links = data["links"].as_array().unwrap();
    let titles: Vec<_> = links
        .iter()
        .map(|link| link["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Perpustakaan UCIC",
            "Digital Library Mahardika",
            "Repository USNI",
            "DIGIDO UCIC Library",
            "eBook UCIC",
            "SiMASITA Repositori",
        ]
    );
    assert_eq!(links[2]["url"], "https://repository.usni.ac.id/");
    assert_eq!(links[2]["host"], "repository.usni.ac.id");
    assert_eq!(links[3]["requires_account"], true);
    assert_eq!(links[4]["requires_account"], true);
    assert_eq!(links[5]["internal_route"], "/library/theses");
    assert_eq!(links[5]["is_internal"], true);
    assert_eq!(links[5]["key"].as_str().unwrap().len(), 12);
    assert!(links[5]["url"].is_null());
    assert!(links[5]["host"].is_null());

    let invalid = r#"
        <div class="card"><h6>Action</h6><a href="https://my.cic.ac.id/?act=logout">Go</a></div>
        <div class="card"><h6>Not HTTP</h6><a href="ftp://example.test/file">Go</a></div>
    "#;
    let fallback = library::extract(invalid, config).unwrap();
    assert_eq!(fallback["found"], false);
    assert_eq!(fallback["source"], "config");
    assert_eq!(
        fallback["links"],
        json!(library::fallback_links(&config.library.fallback_links))
    );
    assert_eq!(fallback["links"][5]["key"], links[5]["key"]);
    assert_timestamp(&fallback["extracted_at"]);
    assert_eq!(
        library::extract(LOGIN, config),
        Err(ExtractionError::LoginPage)
    );
}

#[test]
fn dashboard_joins_fixture_and_preparsed_inputs_without_inventing_metrics() {
    let profile = profile::parse(PROFILE, &PortalConfig::from_env(&Env::default()));
    let classes = json!({"classes": [{
        "schedule": {"day": "Sabtu", "start_time": "09:30:00", "end_time": "11:00:00", "time_range": "09:30:00-11:00:00"},
        "course_info": {"code": "IF101", "name": "Algoritma", "credits": "3 SKS"},
        "lecturer_info": {"name": "Dosen Uji"},
        "join_link": {"params": {"id": 2265, "dosen_id": "5240", "course_id": "8810"}},
    }], "semester_info": {"semester": "6"}});
    let student_course = json!({"classes": [{
        "schedule": {"day": "Saturday", "start_time": "09:30:00", "end_time": "11:00:00"},
        "course_info": {"code": "if101"},
        "class_room_info": {"class_name": "A", "room": "R1"},
    }], "_sync": {"data_origin": "server_cache"}});
    let reference = NaiveDate::from_ymd_opt(2026, 4, 11)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap();
    let data = dashboard::extract(
        DASHBOARD,
        dashboard::DashboardInputs {
            profile: &profile,
            sipandai_classes: &classes,
            student_course: &student_course,
            credit_page: Some(CREDIT),
            credit_from_cache: false,
            requested_fresh: true,
            reference,
        },
    )
    .unwrap();
    assert_eq!(
        data["dashboard_overview"],
        json!({
            "total_courses": "1", "total_credits": "3", "gpa": null, "outstanding_payments": null,
        })
    );
    assert_eq!(
        data["user_info"],
        json!({
            "name": "Mahasiswa Contoh", "nama": "Mahasiswa Contoh", "student_id": "20990000001",
            "nim": "20990000001", "program_studi": "SISTEM INFORMASI - S1",
        })
    );
    assert_eq!(
        data["classes_summary"],
        json!({
            "total_classes": 1, "active_semester": "6", "day": "Sabtu", "date": "2026-04-11",
            "today_classes_count": 1, "actionable_attendance_count": 0,
            "today_classes": [{
                "class_id": "2265", "dosen_id": "5240", "course_id": "8810", "course_code": "IF101",
                "course_name": "Algoritma", "lecturer_name": "Dosen Uji", "class_name": "A", "room": "R1",
                "schedule": {"day": "Sabtu", "time": "09:30:00-11:00:00", "start_time": "09:30:00", "end_time": "11:00:00"},
                "active_now": true,
            }],
        })
    );
    assert_eq!(data["recent_activity"], json!([]));
    assert_eq!(data["_sync"]["data_origin"], "server_cache");
    assert_eq!(data["_sync"]["requested_fresh"], true);
}

#[test]
fn dashboard_uses_credit_fallback_only_if_class_and_overview_totals_are_missing() {
    let reference = NaiveDate::from_ymd_opt(2026, 4, 11)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap();
    let inputs = |credit_page| dashboard::DashboardInputs {
        profile: &Value::Null,
        sipandai_classes: &Value::Null,
        student_course: &Value::Null,
        credit_page,
        credit_from_cache: true,
        requested_fresh: false,
        reference,
    };
    let with_credit = dashboard::extract(DASHBOARD, inputs(Some(CREDIT))).unwrap();
    assert_eq!(with_credit["dashboard_overview"]["total_credits"], "24");
    assert_eq!(with_credit["_sync"]["data_origin"], "server_cache");
    let overview = r#"
        <table><tr><td>Mata Kuliah</td><td>9</td></tr><tr><td>SKS</td><td>18 SKS</td></tr></table>
        <div class="activity-item"><h4>Announcement</h4><span class="time">Today</span><p>Details</p></div>
        <div class="activity-item"><p>No title</p></div>
    "#;
    assert_eq!(
        dashboard::parse(overview)["dashboard_overview"]["total_courses"],
        "9"
    );
    let from_overview = dashboard::extract(overview, inputs(Some(CREDIT))).unwrap();
    assert_eq!(from_overview["dashboard_overview"]["total_credits"], "18");
    assert_eq!(from_overview["_sync"]["data_origin"], "upstream");
    assert_eq!(
        from_overview["recent_activity"],
        json!([{
            "title": "Announcement", "date": "Today", "description": "Details",
        }])
    );
    assert_eq!(dashboard::parse_credit_page_total(""), None);
    assert_eq!(
        dashboard::extract("", inputs(None)).unwrap()["dashboard_overview"]["total_credits"],
        "0"
    );
    assert_eq!(
        dashboard::extract(LOGIN, inputs(None)),
        Err(ExtractionError::LoginPage)
    );
}

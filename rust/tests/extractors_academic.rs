use app::config::portal::PortalConfig;
use app::extractors::{ExtractionError, khs, krs, krs_detail, krs_page, student_course};
use chrono::NaiveDate;
use laravel::config::Env;
use serde_json::{Value, json};

macro_rules! fixture {
    ($file:literal) => {
        include_str!(concat!("../../tests/Fixtures/portal/", $file, ".html"))
    };
}

const CREDIT: &str = fixture!("student_credit");
const RAW_CREDIT: &str = fixture!("student_credit_raw");
const DETAIL: &str = fixture!("student_krs_detail");
const RAW_DETAIL: &str = fixture!("student_krs_detail_raw");
const SCORE: &str = fixture!("sipandai_score");
const RAW_SCORE: &str = fixture!("sipandai_score_raw");
const GRADES: &str = fixture!("student_krs_grades");
const RAW_GRADES: &str = fixture!("student_krs_grades_raw");
const COURSE: &str = fixture!("student_course");
const RAW_COURSE: &str = fixture!("student_course_raw");

fn column(rows: &Value, key: &str) -> Vec<Value> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row[key].clone())
        .collect()
}

#[test]
fn credit_pages_preserve_identity_period_status_and_totals() {
    let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
    let normalized = krs::parse_at(CREDIT, today);
    let raw = krs::parse_at(RAW_CREDIT, today);
    for key in [
        "academic_period",
        "student",
        "periods",
        "status",
        "dpa",
        "notice_text",
    ] {
        assert_eq!(raw[key], normalized[key], "{key}");
    }
    assert_eq!(
        normalized["academic_period"],
        json!({
            "label": "T.A 2026/2027 Semester Ganjil", "academic_year": "2026/2027", "term": "ganjil", "source": "credit"
        })
    );
    assert_eq!(normalized["student"]["nim"], "20990000001");
    assert_eq!(
        normalized["period"],
        json!({"start": "2026-09-17", "end": "2026-10-31"})
    );
    assert_eq!(normalized["notice"]["is_future"], true);
    assert_eq!(normalized["status"]["code"], "pending_dpa");
    assert_eq!(normalized["dpa"]["email"], "dosen@example.test");
    assert_eq!(
        normalized["courses"][3]["name"],
        "Mata Kuliah Tiga Dua (Teori & Praktik)"
    );
    assert_eq!(
        normalized["totals"],
        json!({"courses": 6, "sks": 14, "source": "portal", "consistent": true})
    );
    assert_eq!(
        raw["totals"],
        json!({"courses": 10, "sks": 24, "source": "portal", "consistent": true})
    );
    assert_eq!(
        raw["courses"][0],
        json!({"code": "SIX053301", "name": "Mata Kuliah Berjalan Satu", "sks": 2, "semester": 5})
    );
    assert_eq!(raw["registration_form_detected"], false);
}

#[test]
fn credit_registration_reports_field_names_without_values() {
    let form = r#"<form method="post" action="?mod=student&act=simpankrs&token=hidden">
        <input type="hidden" name="txt_creditid" value="hidden">
        <input type="checkbox" name="mk[]" value="hidden">
        <input type="checkbox" name="mk[]" value="hidden">
        <select name="kelas"><option>hidden</option><option>hidden</option></select>
        <input type="submit" name="cmd" value="Simpan KRS"></form>"#;
    let heading = r#"<h4 class="title">DAFTAR MATA KULIAH YANG DIRENCANAKAN (KRS)</h4>"#;
    let credit = CREDIT.replacen(heading, &format!("{heading}{form}"), 1);
    assert_ne!(credit, CREDIT);
    let result = krs::extract(&credit).unwrap();
    assert_eq!(result["registration_form_detected"], true);
    assert_eq!(
        result["registration_form"],
        json!({
            "forms": [{"action": "?mod=student&act=simpankrs", "method": "POST",
                "field_names": ["txt_creditid", "mk[]", "kelas", "cmd"], "option_count": 4}], "control_count": 4
        })
    );
    assert!(!result["registration_form"].to_string().contains("hidden"));

    let malformed = r#"<table><tr><td colspan="3">Pilih mata kuliah</td></tr>
        <form method="post" action="?mod=student&act=simpankrs"><input type="hidden" name="txt_creditid">
        <tr><td><input type="checkbox" name="mk[]"></td><td>MK7001</td><td>3</td></tr>
        <tr><td><input type="checkbox" name="mk[]"></td><td>MK7002</td><td>2</td></tr>
        <tr><td colspan="3"><input type="submit" name="cmd"></td></tr></form></table>"#;
    let credit = CREDIT.replacen(heading, &format!("{heading}{malformed}"), 1);
    assert_eq!(
        krs::extract(&credit).unwrap()["registration_form"],
        json!({
            "forms": [{"action": "?mod=student&act=simpankrs", "method": "POST",
                "field_names": ["txt_creditid", "mk[]", "cmd"], "option_count": 2}], "control_count": 3
        })
    );
}

#[test]
fn credit_uses_computed_totals_when_portal_footer_is_missing() {
    let totals =
        regex::Regex::new(r#"(?s)<tr>\s*<td colspan="3" align="right">Total[^<]*</td>.*?</tr>"#)
            .unwrap();
    let credit = totals.replace_all(CREDIT, "");
    assert_ne!(credit, CREDIT);
    assert_eq!(
        krs::extract(&credit).unwrap()["totals"],
        json!({
            "courses": 6, "sks": 14, "source": "computed", "consistent": true
        })
    );
}

#[test]
fn krs_detail_ignores_khs_and_confirms_only_matching_ids() {
    let detail = krs_detail::extract(DETAIL, 90004).unwrap();
    assert_eq!(
        detail["header"],
        json!({
            "academic_year": "2026/2027", "semester": 3, "semester_is_regular": true,
            "semester_label": "Semester 3", "date": "2026-09-23", "nim": "20990000001", "name": "Mahasiswa Contoh"
        })
    );
    assert_eq!(detail["krs_id_confirmed"], true);
    assert_eq!(detail["print_available"], true);
    assert_eq!(detail["status"]["code"], "pending_dpa");
    assert_eq!(
        detail["totals"],
        json!({"courses": 6, "sks": 14, "source": "portal", "consistent": true})
    );
    assert_eq!(
        detail["courses"][5],
        json!({"code": "MK1004", "name": "Mata Kuliah Empat",
        "sks": 2, "semester": 1, "status": "Ulang", "is_retake": true})
    );
    assert!(!detail.to_string().contains("MK2001"));
    assert_eq!(krs_detail::parse(DETAIL, 1234)["krs_id_confirmed"], false);
    let raw = krs_detail::extract(RAW_DETAIL, 90002).unwrap();
    assert_eq!(raw["header"]["date"], "2025-09-22");
    assert_eq!(raw["status"]["code"], "validated");
    assert_eq!(
        raw["totals"],
        json!({"courses": 7, "sks": 18, "source": "portal", "consistent": true})
    );
    assert_eq!(
        column(&raw["courses"], "semester"),
        json!([1, null, 5, 5, null, 5, 5])
            .as_array()
            .unwrap()
            .clone()
    );

    let converted = DETAIL.replace("<td>3</td>", "<td>T</td>");
    let result = krs_detail::parse(&converted, 90004);
    assert_eq!(result["header"]["semester_label"], "Semester T (konversi)");
    assert_eq!(result["counts_as_study_load"], false);
}

#[test]
fn khs_score_fixtures_use_preceding_headings_and_header_mapped_components() {
    let config = PortalConfig::from_env(&Env::default());
    for (html, counts, label) in [
        (SCORE, json!([0, 5, 4, 0]), "KHS Semester : 2"),
        (RAW_SCORE, json!([0, 9, 7, 0]), "KHS Semester : 2"),
    ] {
        let result = khs::extract(html, &config).unwrap();
        assert_eq!(result["found"], true);
        assert_eq!(result["source"], khs::SOURCE_SCORE);
        assert!(result["cumulative"].is_null());
        assert_eq!(
            result["transcript_print_url"],
            "https://my.cic.ac.id/portal/sipandai/views/transcripts/print.php"
        );
        let semesters = &result["semesters"];
        assert_eq!(json!(column(semesters, "semester")), json!([3, 2, 1, "T"]));
        assert_eq!(json!(column(semesters, "course_count")), counts);
        assert_eq!(semesters[0]["status"], "empty");
        assert!(semesters[0]["ips"].is_null());
        assert_eq!(semesters[1]["label"], label);
        assert_eq!(
            semesters[1]["columns"],
            json!(["absen", "tugas", "uts", "uas"])
        );
        assert_eq!(semesters[3]["is_regular"], false);
    }
    let data = khs::parse(SCORE, &config);
    assert_eq!(
        data["semesters"][1]["courses"][0],
        json!({
            "code": "MK2001", "name": "Mata Kuliah Lima", "sks": 3,
            "components": {"absen": 95.0, "tugas": 90.0, "uts": 92.0, "uas": 94.0},
            "score": null, "letter": "A", "weight": 4.0, "quality_points": 12.0, "is_graded": true
        })
    );
    assert_eq!(data["semesters"][2]["courses"][2]["is_graded"], true);
}

#[test]
fn khs_detail_fixtures_keep_the_official_summary_separate() {
    let config = PortalConfig::from_env(&Env::default());
    for (html, ipk, sks, ips) in [(GRADES, 3.1, 20, 3.25), (RAW_GRADES, 3.21, 42, 3.29)] {
        let data = khs::extract_krs_grades(html, "90004", &config).unwrap();
        assert_eq!(data["source"], khs::SOURCE_KRS_DETAIL);
        assert_eq!(data["krs_id"], "90004");
        assert!(data["transcript_print_url"].is_null());
        assert_eq!(
            json!(column(&data["semesters"], "semester")),
            json!([3, 2, 1, "T"])
        );
        assert_eq!(data["semesters"][1]["columns"], json!(["uts", "uas"]));
        assert_eq!(data["semesters"][1]["ips"], ips);
        assert_eq!(data["cumulative"]["ipk"], ipk);
        assert_eq!(data["cumulative"]["sks_total"], sks);
        assert_eq!(data["cumulative"]["target_sks"], 144);
    }
}

#[test]
fn khs_fallback_weights_and_placeholders_with_reordered_headers() {
    let html = r#"<div><h4>Semester : 2</h4></div><table>
        <tr><th>Nilai</th><th>Bobot</th><th>Kode MK</th><th>SKS</th><th>Mata Kuliah</th><th>Praktik</th></tr>
        <tr><td>A</td><td>-</td><td>mk1</td><td>3</td><td>Satu</td><td>95,5</td></tr>
        <tr><td>T</td><td>0</td><td>mk2</td><td>2</td><td>Dua</td><td>-</td></tr>
        <tr><td colspan="5">Indeks Prestasi Semester :</td><td>3,0</td></tr>
        </table><table><tr><td>I.P. Kumulatif : 3,00 SKS Terkumpul : 5 Sisa SKS : 139 SKS</td></tr></table>"#;
    let data = khs::parse(html, &PortalConfig::from_env(&Env::default()));
    let semester = &data["semesters"][0];
    assert_eq!(semester["status"], "partial");
    assert_eq!(semester["columns"], json!(["praktik"]));
    assert_eq!(semester["courses"][0]["quality_points"], 12.0);
    assert_eq!(semester["courses"][0]["components"]["praktik"], 95.5);
    assert_eq!(semester["courses"][1]["is_graded"], false);
    assert_eq!(semester["ips"], 3.0);
    assert_eq!(data["cumulative"]["target_sks"], 144);
}

#[test]
fn student_course_fixtures_read_student_and_schedule_rows() {
    let normalized = student_course::extract(COURSE).unwrap();
    let raw = student_course::extract(RAW_COURSE).unwrap();
    let student = json!({"program_studi": "SISTEM INFORMASI - S1", "nim": "20990000001", "nama": "Mahasiswa Contoh"});
    assert_eq!(normalized["student_info"], student);
    assert_eq!(raw["student_info"], student);
    assert_eq!(raw["semester_info"], json!({"semester": "5"}));
    assert_eq!(raw["classes"].as_array().unwrap().len(), 10);
    assert_eq!(
        raw["classes"][0]["course_info"],
        json!({"code": "SI090001", "name": "Mata Kuliah Contoh Satu"})
    );
    assert_eq!(raw["classes"][9]["course_info"]["code"], "SI090010");
    let class = &normalized["classes"][1];
    assert_eq!(class["course_info"]["name"], "Perancangan Aplikasi Mobile");
    assert_eq!(class["schedule"]["start_time"], "12:30:00");
    assert_eq!(
        class["class_room_info"],
        json!({"class_name": "SI-EB-1/5, SI-EN-1/5", "room": "Ruang Lab 2"})
    );
    assert_eq!(class["lecturer_info"]["name"], "Dosen Contoh Satu, M.Kom.");
}

#[test]
fn student_course_decodes_entities_but_only_reads_numeric_semester_card_headings() {
    let heading = r#"<h4 class="title">Semester : 5</h4>"#;
    let with_nbsp = RAW_COURSE
        .replace(
            heading,
            r#"<h4 class="title">Semester&nbsp;:&nbsp;5&nbsp;</h4>"#,
        )
        .replace("Mata Kuliah Contoh Dua&nbsp;", "UI &amp; UX Contoh&nbsp;");
    let data = student_course::parse(&with_nbsp);
    assert_eq!(data["semester_info"], json!({"semester": "5"}));
    assert_eq!(data["classes"][1]["course_info"]["name"], "UI & UX Contoh");
    for title in ["Daftar Mata Kuliah", "Semester : T"] {
        let replaced = RAW_COURSE.replace(heading, &format!(r#"<h4 class="title">{title}</h4>"#));
        assert_eq!(student_course::parse(&replaced)["semester_info"], json!([]));
    }
}

#[test]
fn academic_extractors_handle_no_data_and_login_pages() {
    let config = PortalConfig::from_env(&Env::default());
    let empty = "<p>Tidak ada data.</p>";
    assert_eq!(krs::extract(empty).unwrap()["found"], false);
    assert_eq!(krs_detail::extract(empty, 1).unwrap()["found"], false);
    assert_eq!(
        khs::extract(empty, &config).unwrap()["semesters"],
        json!([])
    );
    let schedule = student_course::extract(empty).unwrap();
    for key in ["classes", "semester_info", "student_info"] {
        assert_eq!(schedule[key], json!([]));
    }
    assert_eq!(krs_page::classify_status(None)["code"], "unknown");
    assert_eq!(
        krs_page::classify_status(Some("Belum diajukan"))["code"],
        "not_submitted"
    );
    assert_eq!(
        krs_page::classify_status(Some("Sudah divalidasi tetapi dibatalkan"))["code"],
        "unknown"
    );
    let login = r#"<form><input type="password" name="txt_password"></form>"#;
    for result in [
        krs::extract(login),
        krs_detail::extract(login, 1),
        khs::extract(login, &config),
        khs::extract_krs_grades(login, "1", &config),
        student_course::extract(login),
    ] {
        assert_eq!(result, Err(ExtractionError::LoginPage));
    }
    assert_eq!(
        khs::extract_krs_grades(GRADES, "invalid", &config),
        Err(ExtractionError::InvalidKrsId)
    );
}

use app::config::portal::PortalConfig;
use app::extractors::{ExtractionError, announcement, financial_history};
use chrono::NaiveDate;
use laravel::config::Env;
use regex::Regex;
use serde_json::{Value, json};

const FINANCE: &str = include_str!("../../tests/Fixtures/portal/student_finance_bills.html");
const FINANCE_RAW: &str =
    include_str!("../../tests/Fixtures/portal/student_finance_bills_raw.html");
const FINANCE_OUTSTANDING: &str =
    include_str!("../../tests/Fixtures/portal/student_finance_bills_outstanding.html");
const PAGE_ONE: &str = include_str!("../../tests/Fixtures/portal/student_announcement_page1.html");
const PAGE_ONE_RAW: &str =
    include_str!("../../tests/Fixtures/portal/student_announcement_page1_raw.html");
const PAGE_TWO: &str = include_str!("../../tests/Fixtures/portal/student_announcement_page2.html");
const PAGE_TWO_RAW: &str =
    include_str!("../../tests/Fixtures/portal/student_announcement_page2_raw.html");
const BASE: &str = "https://my.cic.ac.id";
const LOGIN: &str = r#"<form><input type="password" name="txt_password"></form>"#;

fn announcements(html: &str, page: i64) -> Value {
    announcement::parse_at(html, page, BASE, "2026-09-20".parse::<NaiveDate>().unwrap()).unwrap()
}

fn without_timestamp(mut result: Value) -> Value {
    result.as_object_mut().unwrap().remove("extracted_at");
    result
}

fn column(rows: &Value, key: &str) -> Vec<Value> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row[key].clone())
        .collect()
}

#[test]
fn finance_raw_matches_normalized_including_history_and_clear_bills() {
    let data = financial_history::extract(FINANCE_RAW).unwrap();
    assert_eq!(
        without_timestamp(data.clone()),
        without_timestamp(financial_history::extract(FINANCE).unwrap())
    );
    assert_eq!(
        data["student_info"],
        json!({
            "program_studi": "PROGRAM STUDI CONTOH - S1", "academic_year": "2026/2027",
            "nim": "20990000001", "nama": "Mahasiswa Contoh",
        })
    );
    assert_eq!(
        column(&data["payment_history"], "paid_at"),
        ["2026-09-08", "2026-05-14", "2026-03-12", "2026-02-06"]
    );
    assert_eq!(
        column(&data["payment_history"], "installment_stage"),
        [1, 4, 3, 2]
    );
    assert_eq!(data["payment_history"][0]["category"], "Pembayaran UKT");
    assert_eq!(
        data["payment_history"][0]["raw"]["Nominal"],
        "Rp. 1,250,000,-"
    );
    assert_eq!(data["payment_history"][0]["amount_label"], "Rp 1.250.000");
    assert_eq!(
        data["payment_history"][1]["description"],
        "Tahap 4 tahun ke 1"
    );
    assert_eq!(data["summary"]["portal_total_amount"], 5_000_000);
    assert_eq!(data["summary"]["total_paid_amount"], 5_000_000);
    assert_eq!(data["summary"]["totals_match"], true);
    assert_eq!(
        column(&data["summary"]["by_study_year"], "payment_count"),
        [3, 1]
    );
    assert_eq!(data["outstanding_bills"], json!([]));
    assert_eq!(
        data["outstanding_summary"],
        json!({
            "status": "clear", "has_outstanding": false, "total_amount": 0,
            "total_amount_label": "Rp 0", "count": 0, "rows_sum_matches_total": true,
        })
    );
    assert_eq!(
        column(&data["payment_stages"][0]["stages"], "status"),
        ["unknown", "paid", "paid", "paid"]
    );
    assert_eq!(
        data["payment_stages"][0]["stages"][0]["reason"],
        "not_recorded"
    );
    assert_eq!(
        data["payment_stage_summary"]["stage1_paid_for_current_year"],
        true
    );
    assert_eq!(data["payment_stage_summary"]["next_stage"]["stage"], 2);
}

#[test]
fn finance_distinguishes_outstanding_bills_from_history_and_reports_mismatches() {
    let result = financial_history::extract(FINANCE_OUTSTANDING).unwrap();
    assert_eq!(
        column(&result["outstanding_bills"], "amount"),
        [1_250_000, 300_000]
    );
    let bill = &result["outstanding_bills"][0];
    assert_eq!(bill["name"], "UKT Tahap 2 Tahun ke 2");
    assert_eq!(bill["installment_amount"], 1_250_000);
    assert_eq!(bill["academic_year"], "2026/2027");
    assert_eq!(result["outstanding_bills"][1]["academic_year"], Value::Null);
    assert_eq!(result["summary"]["total_records"], 4);
    assert_eq!(
        result["outstanding_summary"]["rows_sum_matches_total"],
        true
    );
    assert_eq!(result["outstanding_total"], 1_550_000);
    assert_eq!(result["payment_stages"][1]["stages"][1]["status"], "unpaid");
    let mismatch = FINANCE_OUTSTANDING.replace("Rp. 1,550,000,-", "Rp. 2,000,000,-");
    let result = financial_history::extract(&mismatch).unwrap();
    assert_eq!(result["outstanding_total"], 2_000_000);
    assert_eq!(
        result["outstanding_summary"]["rows_sum_matches_total"],
        false
    );
    let no_total = FINANCE_OUTSTANDING.replace("Rp. 1,550,000,-", "--");
    let result = financial_history::extract(&no_total).unwrap();
    assert_eq!(result["outstanding_total"], 1_550_000);
    assert_eq!(
        result["outstanding_summary"]["rows_sum_matches_total"],
        Value::Null
    );
}

#[test]
fn finance_fallback_headers_keep_distinct_rows_and_use_latest_date() {
    let page = r"<table><tr><td>No</td><td>Tanggal</td><td>Uraian Pembayaran</td><td>Nominal</td><td>Bank</td></tr>
        <tr><td>1</td><td>20 April 2026</td><td>Praktikum</td><td>Rp 300.000</td><td>BCA</td></tr>
        <tr><td>2</td><td>12 Mei 2026 UKT</td><td>Tahap 1 tahun ke 2 = 1.250.000</td><td>Rp 1.250.000</td><td>BCA</td></tr>
        <tr><td>2</td><td>12 Mei 2026 UKT</td><td>Tahap 1 tahun ke 2 = 1.250.000</td><td>Rp 1.250.000</td><td>BCA</td></tr>
        <tr><td>3</td><td>12 Mei 2026 UKT</td><td>Tahap 1 tahun ke 2 = 1.250.000</td><td>Rp 1.250.000</td><td>BCA</td></tr></table>";
    let result = financial_history::extract(page).unwrap();
    assert_eq!(column(&result["payment_history"], "no"), ["1", "2", "3"]);
    assert_eq!(result["payment_history"][1]["payment_channel"], "BCA");
    assert_eq!(result["summary"]["latest_payment_label"], "20 April 2026");
    assert_eq!(result["summary"]["latest_payment"]["category"], "UKT");
    assert_eq!(result["summary"]["latest_payment"]["paid_at"], "2026-05-12");
    assert_eq!(result["summary"]["totals_match"], Value::Null);
}

#[test]
fn finance_separates_empty_history_from_unknown_and_rejects_login() {
    let shell = financial_history::extract("<main></main>").unwrap();
    assert_eq!(shell["student_info"], json!([]));
    assert_eq!(shell["summary"]["history_available"], false);
    assert_eq!(shell["summary"]["portal_total_amount"], Value::Null);
    assert_eq!(shell["payment_stages"], json!([]));
    let empty =
        financial_history::extract("<table><tr><th>Histori</th><th>Nominal</th></tr></table>")
            .unwrap();
    assert_eq!(empty["summary"]["history_available"], true);
    assert_eq!(empty["payment_history"], json!([]));
    assert_eq!(
        empty["payment_stage_summary"]["current_study_year"],
        Value::Null
    );
    assert_eq!(empty["outstanding_summary"]["status"], "unknown");
    let missing_total = financial_history::extract(&FINANCE.replace("Rp. 0,-", "--")).unwrap();
    assert_eq!(missing_total["outstanding_total"], Value::Null);
    assert_eq!(missing_total["outstanding_summary"]["status"], "unknown");
    assert_eq!(
        financial_history::extract(LOGIN),
        Err(ExtractionError::LoginPage)
    );
}

fn structure(item: &Value) -> Value {
    let html = Regex::new(r"<a [^>]*>")
        .unwrap()
        .replace_all(item["body_html"].as_str().unwrap(), "<a>");
    let html = Regex::new(r"^[^<]*|[^>]*$").unwrap().replace_all(&html, "");
    let tags = Regex::new(r">[^<]*<").unwrap().replace_all(&html, "><");
    json!({
        "title": item["title"], "published_at": item["published_at"], "published_label": item["published_label"],
        "publisher_unit": item["publisher_unit"], "category": item["category"],
        "links": column(&item["links"], "kind"), "emails": item["emails"].as_array().unwrap().len(),
        "deadlines": item["deadlines"].as_array().unwrap().iter().map(|d| json!([d["start"], d["date"], d["type"]])).collect::<Vec<_>>(),
        "steps": column(&item["steps"], "number"), "body_lines": item["body_text"].as_str().unwrap().lines().count(),
        "body_tags": tags,
    })
}

#[test]
fn announcement_raw_and_normalized_pages_keep_body_structure_notice_and_paging() {
    for (raw, normalized, page) in [(PAGE_ONE_RAW, PAGE_ONE, 1), (PAGE_TWO_RAW, PAGE_TWO, 2)] {
        let raw = announcements(raw, page);
        let normalized = announcements(normalized, page);
        assert_eq!(raw["paging"], normalized["paging"]);
        assert_eq!(raw["notice"], normalized["notice"]);
        assert_eq!(raw["notice"]["kind"], "payment");
        assert_eq!(raw["notice"]["dates"], json!(["2024-06-24"]));
        assert_eq!(raw["paging"]["total"], 84);
        assert_eq!(raw["paging"]["from"], (page - 1) * 3 + 1);
        assert_eq!(raw["paging"]["to"], page * 3);
        assert_eq!(
            raw["paging"]["next_url"],
            format!(
                "{BASE}/portal/mahasiswa/?mod=student&act=pengumuman&page={}",
                page + 1
            )
        );
        assert_eq!(raw["items"].as_array().unwrap().len(), 3);
        let structures = |data: Value| {
            data["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(structure)
                .collect::<Vec<_>>()
        };
        assert_eq!(structures(raw), structures(normalized));
    }
}

#[test]
fn announcement_first_page_keeps_publish_metadata_steps_links_and_deadlines() {
    let result = announcements(PAGE_ONE_RAW, 1);
    let items = &result["items"];
    assert_eq!(
        column(items, "category"),
        ["krs", "semester_pendek", "akademik"]
    );
    assert_eq!(
        column(items, "published_date"),
        ["2026-09-17", "2026-07-20", "2026-07-02"]
    );
    let first = &items[0];
    assert_eq!(
        first["title"],
        "Pengisian Her-Registrasi dan KRS Semester Ganjil 2026/2027"
    );
    assert_eq!(first["published_at"], "2026-09-17T00:00:00+07:00");
    assert_eq!(first["publisher"], "Staf BAAK");
    assert_eq!(first["publisher_unit_short"], "BAAK");
    assert_eq!(first["body_text"].as_str().unwrap().lines().count(), 11);
    assert_eq!(
        column(&first["steps"], "number"),
        (1..=8).map(Value::from).collect::<Vec<_>>()
    );
    assert_eq!(first["deadlines"][0]["start"], "2026-09-17");
    assert_eq!(first["deadlines"][0]["date"], "2026-09-19");
    assert_eq!(first["deadlines"][0]["type"], "period");
    assert_eq!(first["deadlines"][0]["is_future"], false);
    assert_eq!(
        column(&items[1]["deadlines"], "date"),
        ["2026-08-16", "2026-08-19", "2026-08-29"]
    );
    assert_eq!(
        items[1]["links"][0],
        json!({"label": "Formulir Google", "url": "https://forms.gle/ContohFormulirSP01",
        "is_file": false, "is_campus_file": false, "kind": "form"})
    );
}

#[test]
fn announcement_second_page_keeps_nested_table_and_disambiguates_duplicate_titles() {
    let data = announcements(PAGE_TWO_RAW, 2);
    let items = data["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["title"], items[1]["title"]);
    assert_ne!(items[0]["id"], items[1]["id"]);
    assert_eq!(items[0]["id"], items[0]["legacy_id"]);
    assert_eq!(items[1]["id"], items[1]["legacy_id"]);
    assert_eq!(
        items[2]["id"],
        announcement::stable_id_of(&items[2]).unwrap()
    );
    for item in items {
        assert_eq!(item["emails"], json!(["dosen@example.test"]));
        assert_eq!(item["links"], json!([]));
        assert_eq!(item["category"], "surat");
        let html = item["body_html"].as_str().unwrap();
        assert!(html.contains(r#"<a href="mailto:dosen@example.test">dosen@example.test</a>"#));
        assert!(!html.contains("cdn-cgi"));
    }
    let html = items[0]["body_html"].as_str().unwrap();
    assert!(html.starts_with(
        "<table><tr><td><p><strong>Surat Pengantar Observasi atau Magang</strong></p>"
    ));
    assert!(html.contains(
        "</td></tr><tr><td><p><strong>Perubahan Format Surat Keterangan Masih Kuliah</strong></p>"
    ));
    assert!(html.ends_with("kalian bisa mengambilnya di BAAK.</p></td></tr></table>"));
}

#[test]
fn announcement_repairs_stray_list_end_and_keeps_loose_body_tables() {
    let first_end = "Terima kasih atas perhatiannya🙏</p>";
    let second_end = "Terima kasih atas perhatiannya.";
    let original = announcements(PAGE_ONE_RAW, 1);
    for closing in ["</div>", "</table>"] {
        let broken = PAGE_ONE_RAW.replacen(first_end, &format!("{first_end}{closing}"), 1);
        assert_ne!(broken, PAGE_ONE_RAW);
        let repaired = announcements(&broken, 1);
        assert_eq!(
            column(&original["items"], "id"),
            column(&repaired["items"], "id")
        );
        assert_eq!(
            column(&original["items"], "body_html"),
            column(&repaired["items"], "body_html")
        );
    }
    let html = format!(
        r#"<div class="table-full-width"><h5>First</h5> 1 Mei 2026, Dipublish oleh BAAK<br><hr>
        <p>Intro</p><h5>Second</h5> 2 Mei 2026, Dipublish oleh BAAK<br><hr><p>{second_end}</p>
        <table><tr><td>Jadwal SP</td><td>20 Agustus 2026</td></tr></table></div>"#
    );
    let result = announcements(&html, 1);
    assert_eq!(result["items"].as_array().unwrap().len(), 2);
    assert!(
        result["items"][1]["body_html"]
            .as_str()
            .unwrap()
            .contains("<td>Jadwal SP</td>")
    );
}

fn custom_announcement(title: &str, body: &str) -> String {
    format!(
        r#"<div class="table-full-width"><table><tr><td><h5>{title}</h5>1 Mei 2026, Dipublish oleh Staf (BAAK)<br><hr>{body}</td></tr></table></div>"#
    )
}

#[test]
fn announcement_sanitizes_markup_and_classifies_safe_links_without_losing_text() {
    let page = custom_announcement(
        "Panduan",
        r#"<script>discard this</script><p class="lead">Baca <a href="javascript:void(0)">ini</a> dan
        <a href="../files/Panduan_KRS.pdf">Panduan KRS</a> atau <a href="?mod=student&amp;act=jobdel">hapus</a></p>
        <h1>Judul Besar</h1><img src="../files/poster.png" alt="Poster">
        <p>Kirim ke dosen@example.test atau buka www.example.test/info. Lihat (https://example.test/jadwal).</p>
        <form><input name="x"></form><table><tr><td colspan="2" width="50%">Sel</td></tr></table><p>&nbsp;</p>"#,
    );
    let item = &announcements(&page, 1)["items"][0];
    let html = item["body_html"].as_str().unwrap();
    for dropped in [
        "<script",
        "discard this",
        "class=",
        "javascript:",
        "jobdel",
        "<img",
        "<form",
        "<input",
        "width=",
        "<h1",
        "<tbody",
    ] {
        assert!(!html.contains(dropped), "{dropped}: {html}");
    }
    assert!(html.contains("Baca ini dan"));
    assert!(html.contains("<p><strong>Judul Besar</strong></p>"));
    assert!(html.contains(">https://example.test/jadwal</a>).</p>"));
    assert!(html.ends_with(r#"<table><tr><td colspan="2">Sel</td></tr></table>"#));
    assert_eq!(
        item["links"][0]["url"],
        format!("{BASE}/portal/files/Panduan_KRS.pdf")
    );
    assert_eq!(
        column(&item["links"], "is_campus_file"),
        [true, false, false, false]
    );
    assert_eq!(
        column(&item["links"], "label"),
        ["Panduan KRS", "Poster", "example.test", "example.test"]
    );
    assert_eq!(item["emails"], json!(["dosen@example.test"]));
}

#[test]
fn announcement_ids_survive_edits_and_deadlines_follow_the_jakarta_day() {
    let body = "<p>Pengisian KRS 28 s/d 3 Februari 2027<br>Libur 20 Desember - 5 Januari 2027<br>Pembayaran paling lambat Jumat, 30 Oktober 2026<br>Rapat 2 November 2026</p>";
    let original = custom_announcement("Info Penting", body);
    let edited = custom_announcement("  INFO   PENTING ", &body.replace("Rapat", "Pertemuan"));
    let earlier = announcements(&original, 1);
    let later = announcement::parse_at(&edited, 1, BASE, "2026-10-31".parse().unwrap()).unwrap();
    let first = &earlier["items"][0];
    let second = &later["items"][0];
    assert_eq!(first["id"], second["id"]);
    assert_ne!(first["legacy_id"], second["legacy_id"]);
    assert_eq!(
        announcement::legacy_id_of(first).unwrap(),
        first["legacy_id"]
    );
    assert_eq!(
        column(&first["deadlines"], "date"),
        ["2026-10-30", "2026-11-02", "2027-01-05", "2027-02-03"]
    );
    assert_eq!(
        column(&first["deadlines"], "start"),
        [
            Value::Null,
            Value::Null,
            json!("2026-12-20"),
            json!("2027-01-28")
        ]
    );
    assert_eq!(first["deadlines"][0]["type"], "deadline");
    assert_eq!(first["deadlines"][0]["is_future"], true);
    assert_eq!(second["deadlines"][0]["is_future"], false);
    let mut stored = [
        json!({"id": "old", "title": "A", "body_text": "B"}),
        json!({"id": "old", "title": "", "legacy_id": "untitled"}),
    ];
    announcement::with_stable_ids(&mut stored);
    assert_eq!(stored[0]["id"], "old");
    assert_eq!(stored[1]["id"], "untitled");
}

#[test]
fn announcement_distinguishes_empty_out_of_range_unknown_and_rejected_pages() {
    let empty = announcements(
        r#"<div class="table-full-width"></div><div class="paging">[ 0-0 dari 0 ]</div>"#,
        0,
    );
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["paging"]["page"], 1);
    assert_eq!(empty["paging"]["last_page"], 1);
    assert_eq!(empty["paging"]["from"], Value::Null);
    let unknown = announcements(&custom_announcement("Halo", "<p>Berita</p>"), 2);
    assert_eq!(unknown["paging"]["total"], Value::Null);
    assert_eq!(unknown["paging"]["last_page"], Value::Null);
    assert_eq!(unknown["paging"]["from"], 4);
    assert_eq!(unknown["paging"]["to"], 4);
    assert_eq!(unknown["paging"]["has_next"], false);
    let past = announcements(PAGE_ONE, 29);
    assert_eq!(past["items"], json!([]));
    assert_eq!(past["paging"]["out_of_range"], true);
    assert_eq!(past["paging"]["from"], Value::Null);
    let config = PortalConfig::from_env(&Env::default());
    assert_eq!(
        announcement::extract(LOGIN, 1, &config),
        Err(ExtractionError::LoginPage)
    );
    assert_eq!(
        announcement::extract("<main>Wrong page</main>", 1, &config),
        Err(ExtractionError::MissingAnnouncementList)
    );
}

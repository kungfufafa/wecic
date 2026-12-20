use app::config::portal::PortalConfig;
use app::extractors::{ExtractionError, sipandai_classes, skkm, skripsi, thesis_repository};
use chrono::NaiveDate;
use serde_json::json;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../tests/Fixtures/portal/", $name, ".html"))
    };
}

const BASE: &str = "https://my.cic.ac.id";
const EMPTY: &str = "<p>Tidak ada data.</p>";
const LOGIN: &str = r#"<form><input type="password" name="txt_password"></form>"#;
const SKKM: &str = fixture!("student_skkm");
const RAW_SKKM: &str = fixture!("student_skkm_raw");
const FILLED_SKKM: &str = fixture!("student_skkm_filled");
const SIMASITA: &str = fixture!("student_simasita_raw");
const SKRIPSI: &str = fixture!("student_skripsi_raw");
const FIRST_PAGE: &str = fixture!("student_repository_page1_raw");
const LAST_PAGE: &str = fixture!("student_repository_last_raw");
const CLASSES: &str = fixture!("sipandai_dashboard");

fn config() -> PortalConfig {
    let app = app::testing::configure()
        .with_envs([
            ("CAMPUS_BASE_URL", BASE),
            ("CAMPUS_SKKM_REQUIRED_POINTS", ""),
        ])
        .create();
    app.config().section::<PortalConfig>().clone()
}

#[test]
fn skkm_empty_raw_and_normalized_lists_are_found() {
    let today = NaiveDate::from_ymd_opt(2026, 9, 1).unwrap();
    let config = config();
    let mut normalized = skkm::parse_at(SKKM, &config, today);
    let mut raw = skkm::parse_at(RAW_SKKM, &config, today);
    normalized.as_object_mut().unwrap().remove("extracted_at");
    raw.as_object_mut().unwrap().remove("extracted_at");
    assert_eq!(raw, normalized);
    assert_eq!(raw["found"], true);
    assert_eq!(raw["entries"], json!([]));
    assert_eq!(
        raw["stats"]["stat_counts"],
        json!({"valid": 0, "invalid": 0, "pending": 0})
    );
    assert_eq!(raw["stats"]["stat_counts"], raw["stats"]["total_points"]);
    assert_eq!(
        raw["graduation_status"],
        json!({"text": "Belum Memenuhi Kelulusan Nilai SKKM", "is_met": false})
    );
    assert_eq!(raw["guide_path"], "files/skkm/Pedoman_SKKM_2024.pdf");
    assert_eq!(raw["guide_year"], 2024);
    assert_eq!(raw["add_available"], true);
    assert_eq!(raw["notice"]["kind"], "skkm");
    assert_eq!(raw["notice"]["dates"], json!([]));
    assert!(raw["summary"]["stat_counts_match_entries"].is_null());
}

#[test]
fn filled_skkm_maps_rows_actions_attachments_and_summary() {
    let data = skkm::extract(FILLED_SKKM, &config()).unwrap();
    let entries = data["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0],
        json!({
            "no": 1, "skkm_id": null, "name": "Kegiatan Contoh Satu", "activity": "UCIC Values",
            "level": "UCIC", "type": "Bina Keluarga Kampus (UCIC)", "points": 10, "points_label": "10",
            "status": "valid", "status_label": "Valid", "has_attachment": true,
            "attachment_path": "files/skkm/SKKM_90001_bukti.pdf", "has_actions": false, "action_types": [],
        })
    );
    assert_eq!(entries[1]["status"], "invalid");
    assert_eq!(entries[1]["skkm_id"], "90002");
    assert_eq!(entries[1]["action_types"], json!(["delete"]));
    assert_eq!(entries[2]["status"], "pending");
    assert_eq!(entries[2]["skkm_id"], "90003");
    assert_eq!(entries[2]["action_types"], json!(["edit", "delete"]));
    assert_eq!(entries[2]["has_attachment"], true);
    assert!(entries[2]["attachment_path"].is_null());
    let serialized = data.to_string();
    for excluded in [
        "act=delskkm",
        "act=editskkm",
        "act=viewlampiran",
        "act=addskkm",
        "confirm(",
        "href",
    ] {
        assert!(!serialized.contains(excluded), "{excluded}");
    }
    assert_eq!(
        data["summary"]["entry_counts"],
        json!({"total": 3, "valid": 1, "invalid": 1, "pending": 1, "unknown": 0})
    );
    assert_eq!(data["summary"]["stat_counts_match_entries"], true);
    assert_eq!(data["summary"]["potential_points"], 15);
    assert_eq!(data["summary"]["points_source"], "portal_totals");
    assert_eq!(data["summary"]["points_by_activity"][0]["valid_points"], 10);
}

#[test]
fn skkm_required_points_and_missing_totals_follow_fallbacks() {
    let mut config = config();
    config.skkm.required_points = Some(40);
    let result = skkm::extract(FILLED_SKKM, &config).unwrap();
    assert_eq!(result["stats"]["required_points_source"], "config");
    assert_eq!(result["summary"]["progress_percent"], 25.0);
    let variant = FILLED_SKKM.replace("<strong>Status Kelulusan SKKM:", "<strong>Minimal poin SKKM untuk kelulusan: 100 poin</strong></p><p><strong>Status Kelulusan SKKM:");
    let result = skkm::extract(&variant, &config).unwrap();
    assert_eq!(result["stats"]["required_points_source"], "portal");
    assert_eq!(result["summary"]["remaining_points"], 90);
    let totals = regex::Regex::new(r"(?is)<p>\s*<strong>\s*Total Poin.*?</p>").unwrap();
    let variant = totals.replace_all(FILLED_SKKM, "");
    assert!(variant.len() < FILLED_SKKM.len());
    let result = skkm::extract(&variant, &config).unwrap();
    assert_eq!(result["summary"]["points_source"], "entries");
    assert_eq!(result["summary"]["potential_points"], 15);
}

#[test]
fn skkm_dom_traversal_handles_wrapped_rows_and_ignores_nested_guide_and_add_links() {
    let html = r#"<div class="main-panel"><div class="content">
      <h4>Daftar Data SKKM</h4>
      <a href="../files/skkm/Guide.pdf">Informasi</a>
      <table><tr><td><table>
        <tr><b><td>Nama</td><td>Status</td><td>Poin</td><td>No</td></b></tr>
        <tr><td>Contoh</td><td>Tidak Disetujui</td><td>2,5</td><td>4.</td></tr>
        <tr><td colspan="4"><a href="?act=addskkm">Tambah</a><a href="../files/skkm/Pedoman_2099.pdf">Pedoman</a></td></tr>
      </table></td></tr></table>
      </div></div>"#;
    let data = skkm::extract(html, &config()).unwrap();
    assert_eq!(data["found"], true);
    assert_eq!(data["guide_path"], "files/skkm/Guide.pdf");
    assert_eq!(data["add_available"], false);
    assert_eq!(data["entries"].as_array().unwrap().len(), 1);
    assert_eq!(data["entries"][0]["no"], 4);
    assert_eq!(data["entries"][0]["status"], "invalid");
    assert_eq!(data["entries"][0]["points"], 2.5);
}

#[test]
fn simasita_merges_requirements_identity_sop_and_skripsi_status() {
    let data = skripsi::extract(SIMASITA, Some(SKRIPSI), &config()).unwrap();
    assert_eq!(data["found"], true);
    assert_eq!(
        data["title"],
        "Sistem Layanan e-Skripsi Universitas Catur Insan Cendekia (SiMASITA)"
    );
    assert_eq!(
        data["student"],
        json!({
            "faculty": "FAKULTAS TEKNOLOGI INFORMASI", "program": "SISTEM INFORMASI",
            "program_raw": "SISTEM INFORMASI - Strata S1", "jenjang": "S1", "nim": "200100099", "name": "MAHASISWA UJI",
        })
    );
    assert_eq!(data["requirements"]["thesis"].as_array().unwrap().len(), 6);
    assert_eq!(data["requirements"]["thesis"][3], "Maksimal 2 Nilai D");
    assert_eq!(
        data["requirements"]["exam"],
        json!([
            "Lembar pengesahan yang ditandatangani pembimbing",
            "Naskah skripsi hardcopy dan softcopy",
            "Jadwal ujian akhir dari program studi",
        ])
    );
    assert_eq!(
        data["thresholds"],
        json!({"min_sks": {"D3": 90, "S1": 130}, "min_ipk": 2.75, "max_d": 2, "allow_e": false})
    );
    assert_eq!(data["threshold_source"], "portal");
    assert_eq!(
        data["documents"],
        json!([
            {"label": "SOP Mekanisme Proses Penyelesaian Tugas Akhir", "path": "files/SOP_Mekanisme_proses_penyelesaian_tugas_akhir.pdf", "filename": "SOP_Mekanisme_proses_penyelesaian_tugas_akhir.pdf"},
            {"label": "Panduan Penulisan Skripsi", "path": "files/Panduan_Penulisan_Skripsi.pdf", "filename": "Panduan_Penulisan_Skripsi.pdf"},
        ])
    );
    assert_eq!(
        data["status"],
        json!({"state": "not_enrolled", "message": "Anda Tidak Mengambil Mata Kuliah Skripsi Pada Semester Ini", "raw_sections": [], "available": true})
    );
}

#[test]
fn simasita_uses_per_field_config_fallbacks_and_ignores_navigation() {
    let mut config = config();
    config
        .thesis
        .default_thresholds
        .min_sks
        .insert("S1".into(), 118);
    config.thesis.default_thresholds.max_d = 1;
    let html = SIMASITA
        .replace("minimal 130 SKS untuk S1", "sesuai ketentuan program studi")
        .replace("Maksimal 2 Nilai&nbsp;D", "Nilai D sesuai ketentuan")
        .replace("Maksimal 2 Nilai D", "Nilai D sesuai ketentuan")
        .replace(
            "<b>Syarat Ujian Skripsi / Tugas Akhir :</b>",
            "<nav><ul><li>Not a requirement</li></ul></nav><b>Syarat Ujian Skripsi / Tugas Akhir :</b>",
        );
    let data = skripsi::extract(&html, None, &config).unwrap();
    assert_eq!(data["threshold_source"], "partial");
    assert_eq!(
        data["thresholds"],
        json!({"min_sks": {"D3": 90, "S1": 118}, "min_ipk": 2.75, "max_d": 1, "allow_e": false})
    );
    assert_eq!(data["threshold_sources"]["min_sks_s1"], "default");
    assert_eq!(data["threshold_sources"]["min_ipk"], "portal");
    assert_eq!(data["status"]["available"], false);
    assert!(
        !data["requirements"]
            .to_string()
            .contains("Not a requirement")
    );
}

#[test]
fn active_skripsi_redacts_identity_action_links_and_form_values() {
    let heading = "Anda Tidak Mengambil Mata Kuliah Skripsi Pada Semester Ini";
    let content = r#"<div class="card"><div class="header"><h4 class="title">Data Skripsi</h4></div>
        <table><tr><td>Judul</td><td>:</td><td>Judul Uji Coba</td></tr>
        <tr><td>N I M</td><td>:</td><td>200100099</td></tr></table>
        <form><input type="hidden" name="id_skripsi" value="private-value"><input type="file" name="berkas"></form>
        <a href="?mod=student&act=hapusskripsi&id=77">Hapus</a>
        <a href="../files/skripsi/kolokium/PROPOSAL-UJI.pdf">Proposal</a></div>"#;
    let status = SKRIPSI.replace(heading, "").replacen(
        r#"<table class="table table-hover">"#,
        &format!(r#"{content}<table class="table table-hover">"#),
        1,
    );
    let data = skripsi::parse_skripsi_status_page(&status, BASE);
    assert_eq!(data["state"], "active_unparsed");
    let section = data["raw_sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["title"] == "Data Skripsi")
        .unwrap();
    assert_eq!(
        section["fields"],
        json!([{"label": "Judul", "value": "Judul Uji Coba"}])
    );
    assert_eq!(section["form_fields"], json!(["id_skripsi", "berkas"]));
    assert_eq!(
        section["links"],
        json!([
            {"label": "Hapus", "path": null}, {"label": "Proposal", "path": "files/skripsi/kolokium/PROPOSAL-UJI.pdf"},
        ])
    );
    assert!(!section.to_string().contains("private-value"));
    assert!(!section.to_string().contains("hapusskripsi"));
}

#[test]
fn thesis_repository_groups_raw_rows_and_tracks_paging() {
    let first = thesis_repository::extract(FIRST_PAGE, 1, BASE).unwrap();
    assert_eq!(first["found"], true);
    assert_eq!(first["records"].as_array().unwrap().len(), 4);
    let mut record = first["records"][0].clone();
    let key = record
        .as_object_mut()
        .unwrap()
        .remove("record_key")
        .unwrap();
    assert_eq!(key, thesis_repository::record_key(&record));
    assert_eq!(key, "6e8dcb614e5a3420013855608a1d3bc96d117e92");
    assert_eq!(
        record,
        json!({
            "no": 1, "academic_year": "2023/2024", "program": "SISTEM INFORMASI", "nim": "190100001",
            "author": "MAHASISWA CONTOH SATU", "title": "SISTEM INFORMASI PERSEDIAAN BARANG BERBASIS WEB PADA TOKO CONTOH",
            "advisor_1": "Dosen Contoh Alfa, S.Kom., M.Kom.", "advisor_2": "Dosen Contoh Beta, S.T., M.T.",
            "file_path": "files/skripsi/kolokium/TUGAS AKHIR-SIDANG-190100001-KOLOKIUM-a1b2c.pdf", "page": 1,
        })
    );
    assert_eq!(first["records"][1]["author"], "Mahasiswa Contoh Dua");
    assert_eq!(
        first["records"][1]["advisor_1"],
        "Dosen Contoh Gamma, M.Kom."
    );
    assert!(first["records"][1]["advisor_2"].is_null());
    assert!(first["records"][2]["file_path"].is_null());
    assert_eq!(
        first["records"][2]["record_key"],
        "2c44a31ce50672f8710df5ee7062d95fd243d42a"
    );
    assert_eq!(
        first["paging"],
        json!({"page": 1, "per_page": 100, "total": 212, "last_page": 3, "has_next": true, "next_page": 2})
    );
    let last = thesis_repository::extract(LAST_PAGE, 3, BASE).unwrap();
    assert_eq!(last["paging"]["has_next"], false);
    assert!(last["paging"]["next_page"].is_null());
}

#[test]
fn repository_index_stops_deduplicates_reuses_and_keeps_partial_reads() {
    let index = thesis_repository::extract_index(FIRST_PAGE, None, BASE, |page| {
        assert_eq!(page, 2);
        Some(LAST_PAGE)
    })
    .unwrap();
    assert_eq!(index["complete"], true);
    assert_eq!(index["reused_snapshot"], false);
    assert_eq!(index["pages_loaded"], 2);
    assert_eq!(index["record_count"], 5);
    assert_eq!(index["records"][4]["program"], "KOMPUTERISASI AKUNTANSI");
    let reused =
        thesis_repository::extract_index(FIRST_PAGE, Some(&index), BASE, |_| panic!("unchanged"))
            .unwrap();
    assert_eq!(reused["reused_snapshot"], true);
    assert_eq!(reused["records"], index["records"]);
    for later in [None, Some(EMPTY)] {
        let partial = thesis_repository::extract_index(FIRST_PAGE, None, BASE, |_| later).unwrap();
        assert_eq!(partial["complete"], false);
        assert_eq!(partial["record_count"], 4);
    }
    assert_eq!(
        thesis_repository::extract_index(FIRST_PAGE, None, BASE, |_| Some(LOGIN)),
        Err(ExtractionError::LoginPage)
    );
    assert_eq!(
        thesis_repository::extract_index(EMPTY, None, BASE, |_| None),
        Err(ExtractionError::MissingRepositoryTable)
    );
}

#[test]
fn repository_without_a_total_follows_next_links_up_to_the_page_cap() {
    let template = FIRST_PAGE.replace("[ 1-100 of 212 ]", "[ jumlah tidak diketahui ]");
    let pages: Vec<_> = (1..=thesis_repository::MAX_PAGES)
        .map(|page| template.replace("&page=2", &format!("&page={}", page + 1)))
        .collect();
    let mut calls = Vec::new();
    let capped = thesis_repository::extract_index(&pages[0], None, BASE, |page| {
        calls.push(page);
        pages.get((page - 1) as usize).map(String::as_str)
    })
    .unwrap();
    assert!(capped["total"].is_null());
    assert_eq!(capped["pages_loaded"], thesis_repository::MAX_PAGES);
    assert_eq!(capped["complete"], false);
    assert_eq!(
        calls,
        (2..=thesis_repository::MAX_PAGES).collect::<Vec<_>>()
    );
    let complete =
        thesis_repository::extract_index(&pages[0], None, BASE, |_| Some(LAST_PAGE)).unwrap();
    assert!(complete["total"].is_null());
    assert_eq!(complete["record_count"], 5);
    assert_eq!(complete["complete"], true);
}

#[test]
fn sipandai_dashboard_extracts_classes_schedule_and_join_parameters() {
    let data = sipandai_classes::extract(CLASSES).unwrap();
    assert_eq!(
        data["student_info"]["program_studi"],
        "SISTEM INFORMASI - S1"
    );
    assert_eq!(data["classes"].as_array().unwrap().len(), 7);
    let first = &data["classes"][0];
    assert_eq!(first["schedule"]["day"], "Senin");
    assert_eq!(first["schedule"]["start_time"], "09:30:00");
    assert_eq!(first["schedule"]["formatted_time"], "09:30 - 11:00");
    assert_eq!(
        first["course_info"],
        json!({"code": "UC01024011", "name": "Bahasa Indonesia"})
    );
    assert_eq!(
        first["lecturer_info"],
        json!({"name": "Dosen Contoh Tiga, M.Pd", "contact": "081200000001", "email": "dosen.tiga@example.test"})
    );
    assert_eq!(
        first["join_link"]["params"],
        json!({"id": "2265", "dosen_id": "5240", "course_id": "8810"})
    );
}

#[test]
fn sipandai_falls_back_for_day_only_and_absent_contacts_or_join_link() {
    let html = r#"<div class="card"><div class="header"><h4>Semester : 3</h4></div></div>
      <div class="card"><div class="header"><h4>Daftar Kelas Yang Diikuti</h4></div>
      <table><tr><th>No</th></tr><tr><td>1</td><td>SELASA</td><td>SI001&nbsp;UI &amp; UX</td><td>Dosen Satu</td><td></td></tr></table></div>"#;
    let data = sipandai_classes::extract(html).unwrap();
    assert_eq!(data["semester_info"], json!({"semester": "3"}));
    let first = &data["classes"][0];
    assert_eq!(first["schedule"], json!({"day": "Selasa", "raw": "SELASA"}));
    assert_eq!(
        first["course_info"],
        json!({"code": "SI001", "name": "UI & UX"})
    );
    assert_eq!(
        first["lecturer_info"],
        json!({"name": "Dosen Satu", "contact": null, "email": null})
    );
    assert_eq!(first["join_link"], json!([]));
}

#[test]
fn campus_extractors_distinguish_empty_pages_from_expired_sessions() {
    let config = config();
    let skkm_data = skkm::extract(EMPTY, &config).unwrap();
    assert_eq!(skkm_data["found"], false);
    assert_eq!(skkm_data["add_available"], false);
    assert!(skkm_data["summary"]["points_source"].is_null());
    let thesis = skripsi::extract(EMPTY, Some(EMPTY), &config).unwrap();
    assert_eq!(thesis["found"], false);
    assert_eq!(thesis["threshold_source"], "default");
    assert_eq!(thesis["status"]["available"], true);
    assert_eq!(thesis["status"]["state"], "unknown");
    assert_eq!(
        thesis_repository::extract(EMPTY, 1, BASE).unwrap()["found"],
        false
    );
    let classes = sipandai_classes::extract(EMPTY).unwrap();
    for key in ["classes", "semester_info", "student_info"] {
        assert_eq!(classes[key], json!([]));
    }
    for result in [
        skkm::extract(LOGIN, &config),
        skripsi::extract(LOGIN, None, &config),
        skripsi::extract(SIMASITA, Some(LOGIN), &config),
        thesis_repository::extract(LOGIN, 1, BASE),
        sipandai_classes::extract(LOGIN),
    ] {
        assert_eq!(result, Err(ExtractionError::LoginPage));
    }
}

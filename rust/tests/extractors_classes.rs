use app::extractors::{ExtractionError, classes, sipandai_classes};
use serde_json::{Value, json};

const DETAIL: &str = include_str!("../../tests/Fixtures/portal/sipandai_course_detail.html");
const LIST: &str = include_str!("../../tests/Fixtures/portal/sipandai_dashboard.html");
const ASSIGNMENT: &str = include_str!("../../tests/Fixtures/portal/meeting_assignment_detail.html");
const CLASS_URL: &str = "https://my.cic.ac.id/portal/sipandai/views/?mod=sipandai&act=download&id=1234&dosen_id=5678&course_id=9999";
const LOGIN: &str = r#"<p>Dosen</p><form><input name="username"><input type="password" name="txt_password"></form>"#;

fn class_at(html: &str, today: &str) -> Value {
    classes::parse_class_detail_at(html, CLASS_URL, today.parse().unwrap())
}

#[test]
fn content_type_precedence_covers_files_login_class_errors_and_unknown_pages() {
    for (html, kind) in [
        ("%PDF-1.7", "file_download"),
        ("module.PDF?download=1", "file_download"),
        (LOGIN, "login_page"),
        (DETAIL, "class_info"),
        (
            "<p>Mata kuliah</p><script>error('password')</script>",
            "class_info",
        ),
        (
            "<title>404 Not Found</title><table><tr><td>Mahasiswa</td></tr></table>",
            "error_page",
        ),
        (
            "<table><tr><td>Mahasiswa</td></tr></table>",
            "students_list",
        ),
        ("<p>ok</p>", "unknown"),
    ] {
        assert_eq!(classes::detect_content_type(html), kind);
    }
    let login = classes::extract_class_detail(LOGIN, CLASS_URL);
    assert_eq!(login["found"], false);
    assert_eq!(login["content_type"], "login_page");
    let file =
        classes::extract_class_detail(r#"filename="materi.pdf" 1.5 MB materi.pdf"#, CLASS_URL);
    assert_eq!(
        file["file_info"],
        json!({"filename": "materi.pdf", "size": "1.5 MB", "type": "PDF"})
    );
    let students = classes::extract_class_detail(
        "<p>Mahasiswa</p><table><tr><th>NIM</th><th>Nama</th></tr><tr><td>1</td><td>Nama &amp; Gelar</td></tr></table>",
        CLASS_URL,
    );
    assert_eq!(
        students["students_list"][1],
        json!({"nim": "1", "name": "Nama & Gelar"})
    );
}

#[test]
fn class_detail_reads_course_contact_assignment_history_and_materials_from_fixture() {
    let data = class_at(DETAIL, "2025-11-06");
    assert_eq!(data["request_url"], CLASS_URL);
    assert_eq!(data["content_type"], "class_info");
    assert_eq!(data["found"], true);
    assert_eq!(data["course_info"]["name"], "Enterprise Resource Planning");
    assert_eq!(data["course_info"]["code"], "SIE053004");
    assert_eq!(data["course_info"]["credits"], "3");
    assert_eq!(data["lecturer_info"]["name"], "Dosen Contoh Empat, M.Kom.");
    assert_eq!(data["lecturer_info"]["email"], "dosen.empat@example.test");
    assert_eq!(
        data["assignment_history"]["assignments"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(data["assignment_history"]["average_score"], "0");
    let materials = data["course_materials"].as_array().unwrap();
    assert_eq!(
        materials
            .iter()
            .take(3)
            .map(|entry| entry["meeting_number"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [5, 4, 3]
    );
    assert_eq!(materials[0]["date"], "Rabu, 05 November 2025");
    assert_eq!(materials[0]["time"], "16:00");
    assert_eq!(materials[4]["date"], "Senin, 29 September 2025");
    assert!(
        !materials[0]["description"]
            .as_str()
            .unwrap()
            .contains("Join Pertemuan")
    );
    assert!(
        materials
            .iter()
            .all(|entry| entry.get("raw_html").is_none())
    );
    let no_average = regex::Regex::new(
        r#"(?s)<tr>\s*<td align="right" colspan="4">\s*<h6> RATA-RATA NILAI TUGAS </h6>.*?</tr>"#,
    )
    .unwrap()
    .replacen(DETAIL, 1, "");
    assert_ne!(no_average, DETAIL);
    let data = class_at(&no_average, "2025-11-06");
    assert_eq!(data["assignment_history"]["average_score"], Value::Null);
    assert_eq!(
        data["assignment_history"]["assignments"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn class_detects_empty_templates_but_accepts_name_only_courses_and_hyphens() {
    let prefix = DETAIL.split_once(r#"<div class="app-wrapper">"#).unwrap().0;
    let page = |course: &str| {
        format!(
            r#"{prefix}<div class="card"><div class="content"><table>
        <tr><td>Nama Mata Kuliah</td><td>:</td><td><b>{course}</b></td></tr></table></div></div>"#
        )
    };
    let empty = classes::extract_class_detail(&page(" -  -  SKS "), CLASS_URL);
    assert_eq!(empty["found"], false);
    assert_eq!(empty["attendance_info"]["summary"], json!([]));
    assert_eq!(empty["course_materials"], json!([]));
    let name_only = classes::extract_class_detail(&page("Enterprise Resource Planning"), CLASS_URL);
    assert_eq!(name_only["found"], true);
    assert_eq!(name_only["course_info"]["code"], "");
    let course =
        classes::extract_class_detail(&page("IF204 - Machine-Learning Dasar - 2 SKS"), CLASS_URL);
    assert_eq!(course["course_info"]["code"], "IF204");
    assert_eq!(course["course_info"]["name"], "Machine-Learning Dasar");
    assert_eq!(course["course_info"]["credits"], "2");
}

#[test]
fn class_list_reuses_the_merged_sipandai_payload_and_decodes_protected_mail() {
    let mut actual = classes::extract_class_list(LIST).unwrap();
    let mut expected = sipandai_classes::extract(LIST).unwrap();
    for payload in [&mut actual, &mut expected] {
        payload.as_object_mut().unwrap().remove("extracted_at");
    }
    assert_eq!(actual, expected);
    assert_eq!(actual["student_info"]["nim"], "20990000001");
    assert_eq!(
        actual["classes"][0]["schedule"]["formatted_time"],
        "09:30 - 11:00"
    );
    assert_eq!(
        actual["classes"][0]["course_info"],
        json!({"code": "UC01024011", "name": "Bahasa Indonesia"})
    );
    let protected = LIST.replacen("Email Dosen : dosen.tiga@example.test</b>",
        r#"Email Dosen : <a href="/cdn-cgi/l/email-protection" data-cfemail="5a3e35293f34742e333d3b1a3f223b372a363f742e3f292e">[email&#160;protected]</a></b>"#, 1);
    assert_ne!(protected, LIST);
    let result = classes::extract_class_list(&protected).unwrap();
    assert_eq!(
        result["classes"][0]["lecturer_info"],
        json!({"name":"Dosen Contoh Tiga, M.Pd","contact":"081200000001","email":"dosen.tiga@example.test"})
    );
    assert_eq!(
        classes::extract_class_list(LOGIN),
        Err(ExtractionError::LoginPage)
    );
}

#[test]
fn class_material_description_excludes_join_buttons_and_retains_their_correct_links() {
    let page = r#"<div class="card"><div class="header"><h5 class="title">Materi Perkuliahan</h5></div><table>
        <tr><td><h6>Materi Kuliah</h6>Jum'at,&nbsp;07&nbsp;Maret&nbsp;2025, Jam : 08:00
        <h6>Uraian Pokok Pembahasan :</h6><p>Lihat <a href="https://example.test/video">video</a> &amp; catatan<br>sebelum kelas</p>
        <a href="?mod=sipandai&amp;act=pertemuan&amp;id=41">Join Pertemuan 2</a></td></tr>
        <tr><td><h6>Materi Pertemuan 3</h6><h6>Uraian Pokok Pembahasan :</h6><p>Bacaan: <a href="https://example.test/">bab 1</a></p></td></tr>
        </table></div>"#;
    let details = class_at(page, "2025-03-07");
    let materials = &details["course_materials"];
    assert_eq!(materials[0]["meeting_number"], 2);
    assert_eq!(materials[0]["date"], "Jum'at, 07 Maret 2025");
    assert_eq!(
        materials[0]["description"],
        "Lihat video & catatan\nsebelum kelas"
    );
    assert_eq!(
        materials[0]["join_link"]["href"],
        "?mod=sipandai&act=pertemuan&id=41"
    );
    assert_eq!(materials[1]["description"], "Bacaan: bab 1");
    assert!(materials[1].get("join_link").is_none());
}

#[test]
fn attendance_distinguishes_future_absences_and_unknown_cells_from_held_meetings() {
    let html = r#"<div class="card"><div class="header"><h6>Presensi Kehadiran Mahasiswa Contoh</h6></div>
        <table><tr><th>P.1</th><th>P.2</th><th>P.3</th><th>P.4</th><th>P.5</th></tr>
        <tr><td><button bgcolor="red" title="Rabu, 3 Maret 2026, Jam 08:15">H</button></td>
        <td><button title="Terlambat">H</button></td><td><img src="bolos.jpg"></td><td><img src="bolos.jpg"></td><td></td></tr></table></div>
        <div class="card"><div class="header"><h5>Materi Perkuliahan</h5></div><table>
        <tr><td><h6>Materi Pertemuan 3</h6>Jumat, 06 Maret 2026</td></tr>
        <tr><td><h6>Materi Pertemuan 4</h6>Jumat, 13 Maret 2026</td></tr></table></div>"#;
    let data = class_at(html, "2026-03-06");
    let attendance = &data["attendance_info"];
    assert_eq!(attendance["student_name"], "Mahasiswa Contoh");
    let meetings = attendance["meetings"].as_array().unwrap();
    let statuses: Vec<_> = meetings
        .iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        ["present", "late", "absent", "upcoming", "upcoming"]
    );
    assert_eq!(meetings[0]["details"]["attendance_time"], "08:15");
    assert_eq!(attendance["summary"]["present"], 2);
    assert_eq!(attendance["summary"]["held_meetings"], 3);
    assert_eq!(attendance["summary"]["absent"], 1);
    assert_eq!(attendance["summary"]["attendance_rate"], 66.7);
    let headerless = r#"<div class="card"><div class="header"><h6>Presensi Kehadiran</h6></div>
        <table><tr><td><img src="izin.jpg"></td><td><img src="sakit.jpg"></td></tr></table></div>"#;
    let data = class_at(headerless, "2026-03-06");
    assert_eq!(data["attendance_info"]["meetings"][1]["meeting_number"], 2);
    assert_eq!(data["attendance_info"]["meetings"][1]["status"], "sick");
    assert_eq!(data["attendance_info"]["summary"]["permit"], 1);
}

#[test]
fn meeting_assignment_fixture_keeps_materials_and_missing_breadcrumb() {
    let data = classes::extract_meeting_detail(ASSIGNMENT, "discussion");
    assert_eq!(data["content_type"], "meeting_detail");
    assert_eq!(data["found"], true);
    assert_eq!(data["meeting_info"]["class_ref"], Value::Null);
    assert_eq!(
        data["materials"]["main_topic"],
        "Pokok Bahasan : Bussines Model"
    );
    assert_eq!(
        data["materials"]["main_material_iframe"],
        "../files/modul/ae614c557843b1df326cb29c57225459-3-mod-fa8.pdf"
    );
    assert_eq!(data["materials"]["assignment_topic"], "Pertemuan 3");
    assert_eq!(
        data["materials"]["assignment_instructions"],
        "Kamis, 09 April 2026"
    );
    assert_eq!(
        data["materials"]["assignment_material_iframe"],
        "../files/latihan/ae614c557843b1df326cb29c57225459-3-lat-fa8.pdf"
    );
}

#[test]
fn real_meeting_pages_match_schedule_attendance_upload_and_conformity() {
    macro_rules! meeting {
        ($id:literal, $course:literal, $number:expr, $class:expr, $lecturer:expr, $date:expr, $time:expr, $due:expr, $upload:expr) => {
            (
                include_str!(concat!(
                    "../../tests/Fixtures/portal/real/meeting_",
                    $id,
                    "_",
                    $course,
                    ".html"
                )),
                $id,
                $course,
                $number,
                $class,
                $lecturer,
                $date,
                $time,
                $due,
                $upload,
            )
        };
    }
    for (html, id, course, number, class, lecturer, date, time, due, upload) in [
        meeting!(
            "36342",
            "9521",
            3,
            "5413",
            "2744",
            "Senin, 05 Oktober 2026",
            "19:36:34",
            "Jumat, 09 Oktober 2026",
            false
        ),
        meeting!(
            "36620",
            "9521",
            4,
            "5413",
            "2744",
            "Senin, 12 Oktober 2026",
            "18:51:21",
            "Sabtu, 17 Oktober 2026",
            false
        ),
        meeting!(
            "36689",
            "9520",
            4,
            "5385",
            "5933",
            "Rabu, 14 Oktober 2026",
            "19:18:39",
            "Rabu, 21 Oktober 2026",
            false
        ),
        meeting!(
            "36783",
            "9525",
            4,
            "5389",
            "6584",
            "Kamis, 15 Oktober 2026",
            "",
            "Selasa, 20 Oktober 2026",
            false
        ),
        meeting!(
            "37082",
            "9525",
            5,
            "5389",
            "6584",
            "Kamis, 22 Oktober 2026",
            "19:20:42",
            "Selasa, 27 Oktober 2026",
            true
        ),
        meeting!(
            "36365",
            "9496",
            3,
            "5391",
            "5933",
            "Rabu, 07 Oktober 2026",
            "",
            "Jumat, 23 Oktober 2026",
            true
        ),
        meeting!(
            "36633",
            "9496",
            4,
            "5391",
            "5933",
            "Rabu, 14 Oktober 2026",
            "",
            "",
            false
        ),
        meeting!(
            "36957",
            "9496",
            5,
            "5391",
            "5933",
            "Rabu, 21 Oktober 2026",
            "",
            "",
            false
        ),
    ] {
        let url = format!("?mod=sipandai&act=discuss&id={id}&courses_id={course}");
        let data = classes::extract_meeting_detail(html, &url);
        assert_eq!(data["request_url"], url);
        assert_eq!(data["found"], true, "{id}");
        assert_eq!(
            data["meeting_info"]["class_ref"],
            json!({"id":class,"dosen_id":lecturer,"course_id":course}),
            "{id}"
        );
        assert!(
            data["meeting_info"]["breadcrumb"]
                .as_str()
                .unwrap()
                .ends_with(&format!(">Pertemuan {number}"))
        );
        assert_eq!(data["schedule_info"]["date"], date, "{id}");
        assert_eq!(data["schedule_info"]["attendance_time"], time, "{id}");
        let (status, state) = if time.is_empty() {
            ("Waktu Absensi Tidak Tersedia", "unavailable")
        } else {
            ("Hadir", "present")
        };
        assert_eq!(
            data["attendance_info"],
            json!({"status":status,"time":time,"state":state}),
            "{id}"
        );
        assert!(
            data["materials"]["main_material_iframe"]
                .as_str()
                .unwrap()
                .contains(&format!("-{number}-mod-")),
            "{id}"
        );
        assert_eq!(data["materials"]["assignment_instructions"], due, "{id}");
        let upload_link = if upload {
            format!("?mod=sipandai&act=send&courses_id={course}&id={id}&pertemuan={number}")
        } else {
            String::new()
        };
        assert_eq!(data["assignment_info"]["upload_link"], upload_link, "{id}");
        let deadline = if due.is_empty() {
            String::new()
        } else {
            let note = if upload {
                ""
            } else {
                " dan Waktu upload tugas sudah berakhir."
            };
            format!("Batas waktu upload tugas Pertemuan {number} Sd {due}{note}")
        };
        assert_eq!(data["assignment_info"]["deadline"], deadline, "{id}");
        if due.is_empty() {
            assert_eq!(
                data["assignment_info"]["status_text"],
                "Tidak ada tugas perkuliahan untuk pertemuan tersebut",
                "{id}"
            );
            assert_eq!(data["materials"]["assignment_material_iframe"], "");
        } else {
            assert_eq!(
                data["materials"]["assignment_topic"],
                format!("Pertemuan {number}")
            );
            assert!(
                data["materials"]["assignment_material_iframe"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("-{number}-lat-"))
            );
        }
        if time.is_empty() {
            assert_eq!(data["conformity_info"]["yes_button"], "", "{id}");
            assert_eq!(data["conformity_info"]["no_button"], "", "{id}");
        } else {
            assert_eq!(
                data["conformity_info"]["yes_button"]["href"],
                format!(
                    "?mod=sipandai&act=kesesuaian&subject={class}&pertemuan={number}&courses={course}&dosen={lecturer}&sesuai=ya&modules={id}"
                )
            );
            assert!(
                data["conformity_info"]["no_button"]["href"]
                    .as_str()
                    .unwrap()
                    .ends_with(&format!("&sesuai=tidak&modules={id}"))
            );
        }
    }
}

#[test]
fn meeting_labels_handle_missing_class_ids_optional_separators_and_explicit_states() {
    let page = |status| {
        format!(
            r#"<div class="card"><div class="header"><h5 class="title"><a href="?act=download&amp;id=1&amp;course_id=2">Kelas</a></h5></div>
        <div class="content"><table><tr><td>Absensi Kehadiran</td><td>:</td><td>{status}</td></tr>
        <tr><td>Upload Tugas</td><td>:</td><td><a href="?act=send">Upload Tugas</a></td></tr>
        <tr><td>Batas waktu upload</td><td>Senin, 27 April 2026</td></tr>
        <tr><td><h5>Pokok Bahasan : Contoh</h5><h5>Uraian Pokok Pembahasan :</h5>
        <p>Konsep data governance<br>Peran data owner</p><h4>Instruksi Tugas Perkuliahan  Pertemuan 5:</h4>
        <h4>  Due Date Tugas Senin,&nbsp;27 April 2026</h4></td></tr></table></div></div>"#
        )
    };
    for (text, state) in [
        ("Tidak Hadir", "absent"),
        ("Terlambat Absen Jam : 08:05:12", "late"),
        ("Izin", "permit"),
        ("Sakit", "sick"),
        ("Silakan scan QR", "open"),
        ("Belum dibuka", "unavailable"),
        ("", "unknown"),
    ] {
        let data = classes::extract_meeting_detail(&page(text), "discussion");
        assert_eq!(data["meeting_info"]["class_ref"], Value::Null);
        assert_eq!(data["attendance_info"]["state"], state);
        assert_eq!(data["assignment_info"]["deadline"], "");
        assert_eq!(data["assignment_info"]["upload_link"], "?act=send");
        assert_eq!(
            data["instructions"]["deadline_text"],
            "Senin, 27 April 2026"
        );
        assert_eq!(data["materials"]["assignment_topic"], "Pertemuan 5");
        assert_eq!(
            data["materials"]["assignment_instructions"],
            "Senin, 27 April 2026"
        );
        assert_eq!(
            data["materials"]["main_description"],
            "Konsep data governance\nPeran data owner"
        );
    }
    let shell = classes::extract_meeting_detail(
        "<div class='app-page-title'>SELAMAT DATANG DI APLIKASI SiPANDAI</div>",
        "discussion",
    );
    assert_eq!(shell["found"], false);
    assert_eq!(shell["attendance_info"]["state"], "unknown");
    assert_eq!(shell["assignment_info"]["upload_link"], "");
}

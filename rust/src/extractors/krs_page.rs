use scraper::ElementRef;
use serde_json::{Map, Value, json};

use super::common::{
    campus_file_path, cell_text, cloudflare_email, normalize, re, row_cells, select, table_rows,
    valid_email,
};

pub(crate) struct LabelledRow<'a> {
    pub key: String,
    pub label: String,
    pub cell: ElementRef<'a>,
}

pub(crate) fn labelled_rows(scope: ElementRef<'_>) -> Vec<LabelledRow<'_>> {
    select(scope, "tr")
        .into_iter()
        .filter_map(|row| {
            let cells = row_cells(row);
            let [label, separator, value] = cells.as_slice() else {
                return None;
            };
            let label = cell_text(*label);
            let key = label_key(&label);
            (!key.is_empty() && cell_text(*separator) == ":").then_some(LabelledRow {
                key,
                label,
                cell: *value,
            })
        })
        .collect()
}

pub(crate) fn label_key(label: &str) -> String {
    re!(r"[^\p{L}\p{N}]+")
        .replace_all(&normalize(label), "")
        .to_lowercase()
}

pub(crate) fn nullable_value(value: &str) -> Option<String> {
    let value = normalize(value);
    (!re!(r"^[\s\-–—.]*$").is_match(&value)).then_some(value)
}

pub(crate) fn academic_year(text: &str) -> Option<String> {
    let year = re!(r"([0-9]{4})\s*/\s*([0-9]{4})").captures(text)?;
    Some(format!("{}/{}", &year[1], &year[2]))
}

pub(crate) fn first_integer(text: &str) -> Option<i64> {
    let digits = re!(r"[0-9]+").find(text)?.as_str();
    Some(digits.parse().unwrap_or(i64::MAX))
}

pub fn classify_status(raw: Option<&str>) -> Value {
    let text = normalize(raw.unwrap_or_default());
    let (code, label) = if text.is_empty() {
        ("unknown", "Status KRS tidak dikenali")
    } else if re!(r"(?i)belum\s+(?:di|ter)?validasi|segera\s+menghubungi\s+dosen\s+dpa").is_match(&text) {
        ("pending_dpa", "Menunggu validasi DPA")
    } else if re!(r"(?i)(?:sudah|telah)\s+(?:di)?validasi|tervalidasi").is_match(&text)
        && !re!(r"(?i)\b(?:tidak|bukan|belum)\s+(?:(?:sudah|telah)\s+)?(?:di|ter)?validasi|\b(?:ditolak|gagal|batal|dibatalkan)\b").is_match(&text)
    {
        ("validated", "Sudah divalidasi DPA")
    } else if re!(r"(?i)\bbelum\b").is_match(&text) {
        ("not_submitted", "KRS belum diajukan")
    } else {
        ("unknown", text.as_str())
    };
    json!({"code": code, "label": label, "raw_text": (!text.is_empty()).then_some(text.as_str())})
}

pub(crate) fn dpa_from_rows(rows: &[LabelledRow<'_>]) -> Option<Value> {
    let mut dpa = Map::from_iter(
        ["name", "nidn", "phone", "whatsapp", "email"].map(|field| (field.to_owned(), Value::Null)),
    );
    for row in rows {
        if let Some(field) = dpa_field(&row.key)
            && dpa[field].is_null()
        {
            let text = cell_text(row.cell);
            let value = if field == "email" {
                cloudflare_email(row.cell).or_else(|| valid_email(&text).then_some(text))
            } else {
                nullable_value(&text)
            };
            dpa.insert(field.into(), json!(value));
        }
    }
    let whatsapp = dpa["phone"].as_str().and_then(whatsapp_number);
    dpa.insert("whatsapp".into(), json!(whatsapp));
    dpa.values()
        .any(|value| !value.is_null())
        .then_some(Value::Object(dpa))
}

fn dpa_field(key: &str) -> Option<&'static str> {
    if !key.contains("dpa") && !key.contains("pembimbingakademik") {
        None
    } else if key.contains("email") {
        Some("email")
    } else if re!(r"tlp|telp|telepon|hp|wa|whatsapp|kontak").is_match(key) {
        Some("phone")
    } else if key.contains("nidn") || key.contains("nip") {
        Some("nidn")
    } else if key.contains("nama") || matches!(key, "dpa" | "dosendpa") {
        Some("name")
    } else {
        None
    }
}

fn whatsapp_number(phone: &str) -> Option<String> {
    let fragment = re!(r"\+?[0-9][0-9\s.\-]{7,}[0-9]").find(phone)?.as_str();
    let digits: String = fragment.chars().filter(char::is_ascii_digit).collect();
    let digits = digits
        .strip_prefix('0')
        .map_or_else(|| digits.clone(), |local| format!("62{local}"));
    re!(r"^62[0-9]{8,13}$").is_match(&digits).then_some(digits)
}

pub(crate) fn semester_value(text: &str) -> (Value, bool, Option<String>) {
    let text = normalize(text);
    if let Some(parts) = re!(r"(?i)^(?:semester\.?\s*)?([0-9]+)$").captures(&text)
        && let number = parts[1].parse::<i64>().unwrap_or(i64::MAX)
        && number > 0
    {
        return (json!(number), true, Some(format!("Semester {number}")));
    }
    if let Some(parts) = re!(r"(?i)^(?:semester\.?\s*)?(\p{L}{1,3})$").captures(&text) {
        let semester = parts[1].to_uppercase();
        let note = if semester == "T" {
            "konversi"
        } else {
            "non-reguler"
        };
        let label = format!("Semester {semester} ({note})");
        return (json!(semester), false, Some(label));
    }
    (Value::Null, false, None)
}

pub(crate) fn is_grade_table(table: ElementRef<'_>) -> bool {
    table_rows(table)
        .into_iter()
        .map(row_cells)
        .find(|cells| !cells.is_empty())
        .is_some_and(|cells| {
            cells
                .into_iter()
                .any(|cell| matches!(label_key(&cell_text(cell)).as_str(), "bobot" | "mutu"))
        })
}

pub(crate) struct CourseTable {
    pub courses: Vec<Value>,
    pub footer: Vec<(String, String)>,
    pub credit_ids: Vec<i64>,
}

pub(crate) fn parse_course_table(table: ElementRef<'_>) -> Option<CourseTable> {
    let mut rows = table_rows(table).into_iter().map(row_cells);
    let columns = rows.find_map(|cells| course_columns(&cells))?;
    let mut result = CourseTable {
        courses: Vec::new(),
        footer: Vec::new(),
        credit_ids: Vec::new(),
    };
    for cells in rows {
        if cells.iter().any(|cell| {
            cell.attr("colspan")
                .and_then(|span| span.trim().parse::<i64>().ok())
                .is_some_and(|span| span > 1)
        }) {
            if let [label, value, ..] = cells.as_slice() {
                let key = label_key(&cell_text(*label));
                if !key.is_empty() {
                    let value = cell_text(*value);
                    if let Some((_, existing)) =
                        result.footer.iter_mut().find(|(label, _)| *label == key)
                    {
                        *existing = value;
                    } else {
                        result.footer.push((key, value));
                    }
                }
            }
            continue;
        }
        if let Some(course) = course_row(&cells, &columns) {
            result.courses.push(course);
        }
        result.credit_ids.extend(
            cells
                .iter()
                .flat_map(|cell| select(*cell, "input[name='txt_creditid']"))
                .filter_map(|input| {
                    let digits = input.attr("value")?.trim();
                    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                        .then(|| digits.parse().unwrap_or(i64::MAX))
                }),
        );
    }
    Some(result)
}

fn course_columns(cells: &[ElementRef<'_>]) -> Option<[Option<usize>; 5]> {
    let mut columns = [None; 5];
    for (index, cell) in cells.iter().enumerate() {
        let field = match label_key(&cell_text(*cell)).as_str() {
            "kode" | "kodemk" | "kodematakuliah" => 0,
            "namamatakuliah" | "matakuliah" | "namamk" => 1,
            "sks" => 2,
            "semester" | "smt" => 3,
            "statusmk" | "status" | "keterangan" => 4,
            _ => continue,
        };
        columns[field].get_or_insert(index);
    }
    (columns[0].is_some() && columns[2].is_some()).then_some(columns)
}

fn course_row(cells: &[ElementRef<'_>], columns: &[Option<usize>; 5]) -> Option<Value> {
    let value = |index: usize| {
        columns[index]
            .and_then(|column| cells.get(column))
            .map_or_else(String::new, |cell| cell_text(*cell))
    };
    let code = value(0);
    if code.is_empty() || label_key(&code) == "kode" {
        return None;
    }
    Some(json!({
        "code": code, "name": nullable_value(&value(1)), "sks": first_integer(&value(2)),
        "semester": first_integer(&value(3)), "status": nullable_value(&value(4)),
    }))
}

pub(crate) fn course_totals(
    courses: &[Value],
    portal_courses: Option<i64>,
    portal_sks: Option<i64>,
) -> Value {
    let computed_courses = courses.len() as i64;
    let computed_sks = courses
        .iter()
        .filter_map(|course| course["sks"].as_i64())
        .fold(0i64, i64::saturating_add);
    let courses = portal_courses.unwrap_or(computed_courses);
    let sks = portal_sks.unwrap_or(computed_sks);
    json!({
        "courses": courses, "sks": sks,
        "source": if portal_courses.is_none() && portal_sks.is_none() { "computed" } else { "portal" },
        "consistent": courses == computed_courses && sks == computed_sks,
    })
}

pub(crate) fn student_photo_path(source: &str, campus_base: &str) -> Option<String> {
    let source = source.trim();
    let basename = source.rsplit('/').next()?;
    if source.is_empty()
        || re!(r"(?i)no[-_ ]?pic|no[-_ ]?photo|no[-_ ]?foto|no[-_ ]?image|default|blank")
            .is_match(basename)
    {
        return None;
    }
    campus_file_path(source, campus_base)
}

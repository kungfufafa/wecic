use std::collections::HashMap;

use scraper::Html;
use serde_json::{Value, json};

use super::common::{cell_text, first, main_content, re, select, timestamp};
use super::dates::iso_date;
use super::krs_page::{
    academic_year, classify_status, course_totals, first_integer, is_grade_table, labelled_rows,
    nullable_value, parse_course_table, semester_value,
};
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str, krs_id: i64) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html, krs_id))
}

pub fn parse(html: &str, krs_id: i64) -> Value {
    let page = Html::parse_document(html);
    let mut values = HashMap::new();
    let mut course_table = None;
    let mut print_available = false;
    for table in select(main_content(&page), "table")
        .into_iter()
        .take_while(|table| !is_grade_table(*table))
    {
        for row in labelled_rows(table) {
            values.entry(row.key).or_insert(row.cell);
        }
        if course_table.is_none() {
            course_table = parse_course_table(table);
        }
        print_available |= first(table, "a[href*='cetakkrs/print.php']").is_some();
    }
    let value = |key| {
        values
            .get(key)
            .and_then(|cell| nullable_value(&cell_text(*cell)))
    };
    let year = value("tahunakademik");
    let semester_text = value("krssemester");
    let (semester, regular, semester_label) =
        semester_value(semester_text.as_deref().unwrap_or_default());
    let (mut courses, credit_ids) = course_table.map_or_else(
        || (Vec::new(), Vec::new()),
        |table| (table.courses, table.credit_ids),
    );
    for course in &mut courses {
        course["is_retake"] = json!(
            course["status"]
                .as_str()
                .is_some_and(|status| re!(r"(?i)^ulang").is_match(status))
        );
    }
    json!({
        "found": year.is_some() || semester_text.is_some() || !courses.is_empty(),
        "krs_id": krs_id,
        "header": {
            "academic_year": year.as_deref().and_then(academic_year),
            "semester": semester, "semester_is_regular": regular, "semester_label": semester_label,
            "date": value("tanggalkrs").as_deref().and_then(iso_date),
            "nim": value("nim"), "name": value("nama"),
        },
        "counts_as_study_load": regular,
        "status": classify_status(value("statuskrs").as_deref()),
        "courses": courses,
        "totals": course_totals(&courses, value("totalmatakuliah").as_deref().and_then(first_integer), value("totalsks").as_deref().and_then(first_integer)),
        "print_available": print_available,
        "krs_id_confirmed": (!credit_ids.is_empty()).then(|| credit_ids.iter().all(|id| *id == krs_id)),
        "extracted_at": timestamp(),
    })
}

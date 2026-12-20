use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{Datelike, Months, NaiveDate};
use scraper::{ElementRef, Html};
use serde_json::{Map, Value, json};

use super::common::{
    cell_text, main_content, normalize, re, row_cells, select, table_rows, timestamp,
};
use super::dates::iso_date;
use super::{ExtractionError, ensure_not_login};

pub fn extract(html: &str) -> Result<Value, ExtractionError> {
    ensure_not_login(html)?;
    Ok(parse(html))
}

pub fn parse(html: &str) -> Value {
    let page = Html::parse_document(html);
    let tables: Vec<_> = select(main_content(&page), "table")
        .into_iter()
        .map(FinanceTable::new)
        .collect();
    let student = student_info(&tables);
    let (mut payments, available, portal_total) = history(&tables);
    let (mut bills, bill_found, bill_total) = bills(&tables);
    let outstanding = outstanding_summary(&bills, bill_found, bill_total);
    let (years, stages) = payment_stages(&payments, &bills, student["academic_year"].as_str());
    for row in payments.iter_mut().chain(&mut bills) {
        if row.get("academic_year").is_none() {
            row["academic_year"] = years
                .iter()
                .find(|year| year["study_year"] == row["study_year"])
                .map_or(Value::Null, |year| year["academic_year"].clone());
        }
    }
    json!({
        "student_info": student, "payment_history": payments, "summary": payment_summary(&payments, available, portal_total),
        "outstanding_bills": bills, "outstanding_summary": outstanding,
        "outstanding_total": outstanding["total_amount"], "outstanding_total_label": outstanding["total_amount_label"],
        "has_outstanding": outstanding["has_outstanding"], "payment_stages": years,
        "payment_stage_summary": stages, "extracted_at": timestamp(),
    })
}

struct FinanceTable<'a> {
    node: ElementRef<'a>,
    rows: Vec<Vec<ElementRef<'a>>>,
    header: Option<usize>,
    labels: Vec<String>,
}

impl<'a> FinanceTable<'a> {
    fn new(node: ElementRef<'a>) -> Self {
        let rows: Vec<_> = table_rows(node)
            .into_iter()
            .map(row_cells)
            .filter(|cells| !cells.is_empty())
            .collect();
        let header = rows
            .iter()
            .position(|cells| cells.iter().any(|cell| cell.value().name() == "th"))
            .or_else(|| rows.iter().take(3).position(|cells| bold_header(cells)));
        let labels = header.map_or_else(Vec::new, |index| {
            rows[index].iter().copied().map(cell_text).collect()
        });
        Self {
            node,
            rows,
            header,
            labels,
        }
    }

    fn is_bill(&self) -> bool {
        self.labels
            .iter()
            .map(|label| label_key(label))
            .any(|label| label.contains("nama tagihan") || label == "tagihan")
    }

    fn looks_like_history(&self) -> bool {
        let text = label_key(&cell_text(self.node));
        if text.contains("nim") && text.contains("nama") && !text.contains("pembayaran") {
            return false;
        }
        [
            "pembayaran",
            "bayar",
            "keuangan",
            "kwitansi",
            "kuitansi",
            "nominal",
            "jumlah",
            "tanggal",
            "semester",
            "bank",
            "tagihan",
        ]
        .into_iter()
        .filter(|signal| text.contains(signal))
        .take(2)
        .count()
            == 2
    }
}

fn label_key(label: &str) -> String {
    let lowercase = normalize(label).to_ascii_lowercase();
    normalize(&re!(r"[^a-z0-9\s]").replace_all(&lowercase, " "))
}

fn bold_header(cells: &[ElementRef<'_>]) -> bool {
    if has_colspan(cells) {
        return false;
    }
    let labeled: Vec<_> = cells
        .iter()
        .copied()
        .filter(|cell| !cell_text(*cell).is_empty())
        .collect();
    labeled.len() >= 2
        && labeled.into_iter().all(|cell| {
            let outside_bold: String = cell
                .descendants()
                .filter_map(|node| {
                    let text = node.value().as_text()?;
                    (!node
                        .ancestors()
                        .filter_map(ElementRef::wrap)
                        .take_while(|parent| *parent != cell)
                        .any(|element| matches!(element.value().name(), "b" | "strong")))
                    .then_some::<&str>(text)
                })
                .collect();
            normalize(&outside_bold).is_empty()
        })
}

fn student_info(tables: &[FinanceTable<'_>]) -> Value {
    let mut student = Map::new();
    for cells in tables
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|cells| (2..=4).contains(&cells.len()))
    {
        let label = label_key(&cell_text(cells[0]));
        let key = match label.as_str() {
            "nim" | "n i m" => "nim",
            "nama" => "nama",
            label if label.contains("nama mahasiswa") => "nama",
            label if label.contains("program studi") => "program_studi",
            label if label.contains("akademik") => "academic_year",
            label if label.contains("angkatan") => "angkatan",
            label if label.contains("status") => "status",
            _ => continue,
        };
        let index = if cells.len() >= 3 && cell_text(cells[1]) == ":" {
            2
        } else {
            1
        };
        let value = cell_text(cells[index]);
        if !value.is_empty() {
            student.insert(key.into(), json!(value));
        }
    }
    if student.is_empty() {
        json!([])
    } else {
        Value::Object(student)
    }
}

fn has_colspan(cells: &[ElementRef<'_>]) -> bool {
    cells.iter().any(|cell| cell.attr("colspan").is_some())
}

fn has_data(cells: &[ElementRef<'_>]) -> bool {
    cells.iter().any(|cell| cell.value().name() == "td")
}

fn total_row(cells: &[ElementRef<'_>]) -> Option<i64> {
    let aligned = || {
        cells.iter().copied().filter(|cell| {
            cell.attr("align")
                .is_some_and(|align| align.trim().eq_ignore_ascii_case("right"))
        })
    };
    let candidates = aligned()
        .flat_map(|cell| select(cell, "b"))
        .chain(aligned())
        .chain(
            cells
                .iter()
                .copied()
                .filter(|cell| cell.attr("colspan").is_none()),
        );
    candidates
        .map(cell_text)
        .find(|value| has_digit(value))
        .map(|value| amount(&value))
}

fn history(tables: &[FinanceTable<'_>]) -> (Vec<Value>, bool, Option<i64>) {
    let mut history_tables: Vec<_> = tables
        .iter()
        .filter(|table| {
            table
                .labels
                .iter()
                .any(|label| label_key(label).contains("histori"))
        })
        .collect();
    if history_tables.is_empty() {
        history_tables.extend(
            tables
                .iter()
                .filter(|table| !table.is_bill() && table.looks_like_history()),
        );
    }
    let mut seen = HashSet::new();
    let mut payments = Vec::new();
    let mut total = None;
    for table in &history_tables {
        let fallback;
        let (header, labels) = if let Some(header) = table.header {
            (header, &table.labels)
        } else if let Some(cells) = table.rows.first() {
            fallback = cells.iter().copied().map(cell_text).collect();
            (0, &fallback)
        } else {
            continue;
        };
        for (index, cells) in table.rows.iter().enumerate() {
            if index == header {
                continue;
            }
            if has_colspan(cells)
                && let Some(amount) = total_row(cells)
            {
                total.get_or_insert(amount);
                continue;
            }
            if let Some(payment) = payment_row(cells, labels) {
                let key = [
                    "no",
                    "reference",
                    "paid_at_label",
                    "amount_label",
                    "description",
                ]
                .map(|field| payment[field].as_str().map(str::to_ascii_lowercase));
                if seen.insert(key) {
                    payments.push(payment);
                }
            }
        }
    }
    (payments, !history_tables.is_empty(), total)
}

fn raw_cells<'a>(
    cells: &[ElementRef<'_>],
    headers: &'a [String],
) -> impl Iterator<Item = (String, String)> + 'a {
    let values: Vec<_> = cells.iter().copied().map(cell_text).collect();
    values.into_iter().enumerate().map(|(index, value)| {
        (
            headers
                .get(index)
                .cloned()
                .unwrap_or_else(|| format!("column_{}", index + 1)),
            value,
        )
    })
}

fn payment_row(cells: &[ElementRef<'_>], headers: &[String]) -> Option<Value> {
    if cells.len() < 2 || !has_data(cells) {
        return None;
    }
    let mut raw = Map::new();
    let mut payment = Map::new();
    for (index, (header, value)) in raw_cells(cells, headers).enumerate() {
        if !value.is_empty() {
            let label = label_key(&header);
            let key = if matches!(label.as_str(), "no" | "nomor") {
                Some("no")
            } else {
                field(
                    &label,
                    &[
                        ("paid_at_label", &["tanggal", "tgl", "histori"]),
                        ("academic_year", &["tahun"]),
                        ("semester", &["semester"]),
                        (
                            "reference",
                            &["kwitansi", "kuitansi", "invoice", "referensi"],
                        ),
                        ("payment_channel", &["bank", "channel", "metode"]),
                        (
                            "amount_label",
                            &["jumlah", "nominal", "dibayar", "nilai", "amount"],
                        ),
                        ("status", &["status"]),
                        (
                            "description",
                            &["jenis", "uraian", "keterangan", "tagihan", "pembayaran"],
                        ),
                    ],
                )
            };
            payment.insert(
                key.map_or_else(|| format!("column_{}", index + 1), str::to_owned),
                json!(value),
            );
        }
        raw.insert(header, json!(value));
    }
    if !headers.is_empty()
        && raw.len() == headers.len()
        && cells
            .iter()
            .copied()
            .map(cell_text)
            .zip(headers)
            .all(|(value, header)| label_key(&value) == label_key(header))
    {
        return None;
    }
    let present = |key| {
        payment
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| value != "0" && !value.is_empty())
    };
    if !(present("paid_at_label") || present("reference"))
        || !(present("amount_label") || present("description"))
    {
        return None;
    }
    if let Some(label) = payment.get("amount_label").and_then(Value::as_str) {
        let value = amount(label);
        if value > 0 {
            payment.insert("amount_label".into(), json!(rupiah(value)));
        }
        payment.insert("amount".into(), json!(value));
    }
    if let Some((date, category)) = payment
        .get("paid_at_label")
        .and_then(Value::as_str)
        .and_then(|label| {
            let parts = re!(r"^(\d{1,2}\s+[A-Za-z]+\s+\d{4})\s*(.*)$").captures(label)?;
            Some((parts[1].to_owned(), parts[2].trim().to_owned()))
        })
    {
        payment.insert("paid_at_label".into(), json!(date));
        if !category.is_empty() {
            payment.insert("category".into(), json!(category));
        }
    }
    let date = payment
        .get("paid_at_label")
        .and_then(Value::as_str)
        .and_then(iso_date);
    let description = payment.get("description").and_then(Value::as_str);
    let (stage, year) = installment(description.unwrap_or_default());
    let repeated_amount = description.and_then(installment_amount);
    if let Some(description) = description {
        payment.insert(
            "description".into(),
            json!(without_installment_amount(description)),
        );
    }
    payment.extend([
        ("paid_at".into(), json!(date)),
        ("installment_stage".into(), json!(stage)),
        ("study_year".into(), json!(year)),
        ("installment_amount".into(), json!(repeated_amount)),
        ("raw".into(), json!(raw)),
    ]);
    Some(Value::Object(payment))
}

fn field<'a>(label: &str, candidates: &[(&'a str, &[&str])]) -> Option<&'a str> {
    candidates
        .iter()
        .find(|(_, words)| words.iter().any(|word| label.contains(word)))
        .map(|(name, _)| *name)
}

fn bills(tables: &[FinanceTable<'_>]) -> (Vec<Value>, bool, Option<i64>) {
    let Some(table) = tables.iter().find(|table| table.is_bill()) else {
        return (vec![], false, None);
    };
    let mut bills = Vec::new();
    let mut total = None;
    for (index, cells) in table.rows.iter().enumerate() {
        if table.header == Some(index) || !has_data(cells) {
            continue;
        }
        if has_colspan(cells) {
            total = total.or_else(|| total_row(cells));
        } else if cells.len() >= 3
            && let Some(bill) = bill_row(cells, &table.labels)
        {
            bills.push(bill);
        }
    }
    (bills, true, total)
}

fn bill_row(cells: &[ElementRef<'_>], headers: &[String]) -> Option<Value> {
    let mut fields = BTreeMap::new();
    let mut raw = Map::new();
    for (header, value) in raw_cells(cells, headers) {
        let label = label_key(&header);
        let key = if matches!(label.as_str(), "no" | "nomor") {
            Some("no")
        } else if label == "ket" {
            Some("description")
        } else {
            field(
                &label,
                &[
                    ("amount", &["nominal", "jumlah", "besar", "amount"]),
                    ("description", &["keterangan", "catatan"]),
                    ("name", &["tagihan", "nama", "jenis", "uraian"]),
                ],
            )
        };
        if let Some(key) = key
            && !value.is_empty()
        {
            fields.entry(key).or_insert_with(|| value.clone());
        }
        raw.insert(header, json!(value));
    }
    let name = fields.get("name").map(String::as_str);
    let label = fields.get("amount");
    let description = fields.get("description").map(String::as_str);
    if name.is_none() && label.is_none() && description.is_none() {
        return None;
    }
    let cost = label
        .filter(|label| has_digit(label))
        .map(|label| amount(label));
    let (stage, year) = installment(&format!(
        "{} {}",
        name.unwrap_or_default(),
        description.unwrap_or_default()
    ));
    let cleaned = description.map(without_installment_amount);
    Some(json!({
        "no": fields.get("no"), "name": name.or(cleaned).unwrap_or("Tagihan"),
        "amount": cost, "amount_label": cost.map(rupiah), "description": cleaned.filter(|text| !text.is_empty()),
        "installment_stage": stage, "study_year": year, "installment_amount": description.and_then(installment_amount), "raw": raw,
    }))
}

fn installment(text: &str) -> (Option<u32>, Option<u32>) {
    let positive = |digits: &str| digits.parse::<u32>().ok().filter(|value| *value > 0);
    if let Some(parts) =
        re!(r"(?i)tahap\s*(?:ke\s*)?-?\s*(\d{1,2})\s*,?\s*tahun\s*(?:ke\s*)?-?\s*(\d{1,2})")
            .captures(text)
    {
        (positive(&parts[1]), positive(&parts[2]))
    } else {
        (
            re!(r"(?i)tahap\s*(?:ke\s*)?-?\s*(\d{1,2})")
                .captures(text)
                .and_then(|parts| positive(&parts[1])),
            None,
        )
    }
}

fn installment_amount(text: &str) -> Option<i64> {
    let parts = re!(r"\s*=\s*([\d.,]+)\s*$").captures(text)?;
    has_digit(&parts[1]).then(|| amount(&parts[1]))
}

fn without_installment_amount(text: &str) -> &str {
    re!(r"\s*=\s*([\d.,]+)\s*$")
        .find(text)
        .map_or(text, |matched| &text[..matched.start()])
        .trim()
}

fn has_digit(text: &str) -> bool {
    text.bytes().any(|byte| byte.is_ascii_digit())
}

fn amount(text: &str) -> i64 {
    text.bytes()
        .filter(u8::is_ascii_digit)
        .fold(0_i64, |amount, byte| {
            amount
                .saturating_mul(10)
                .saturating_add(i64::from(byte - b'0'))
        })
}

fn rupiah(value: i64) -> String {
    let digits = value.to_string();
    let mut result = String::from("Rp ");
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            result.push('.');
        }
        result.push(char::from(digit));
    }
    result
}

fn sum_rows(rows: &[Value]) -> i64 {
    rows.iter()
        .filter_map(|row| row["amount"].as_i64())
        .fold(0, i64::saturating_add)
}

fn outstanding_summary(bills: &[Value], found: bool, portal: Option<i64>) -> Value {
    if !found || (portal.is_none() && bills.is_empty()) {
        return json!({"status": "unknown", "has_outstanding": null, "total_amount": null,
            "total_amount_label": null, "count": bills.len(), "rows_sum_matches_total": null});
    }
    let sum = sum_rows(bills);
    let total = portal.unwrap_or(sum);
    let outstanding = total > 0 || !bills.is_empty();
    json!({"status": if outstanding { "outstanding" } else { "clear" }, "has_outstanding": outstanding,
        "total_amount": total, "total_amount_label": rupiah(total), "count": bills.len(),
        "rows_sum_matches_total": portal.map(|portal| portal == sum)})
}

#[derive(Default)]
struct PaymentGroup<'a> {
    academic_year: Option<&'a str>,
    count: usize,
    amount: i64,
    stages: BTreeSet<u64>,
}

fn payment_summary(payments: &[Value], available: bool, portal_total: Option<i64>) -> Value {
    let total = sum_rows(payments);
    let mut latest = None;
    let mut groups = BTreeMap::<u64, PaymentGroup<'_>>::new();
    for payment in payments {
        if let Some(date) = payment["paid_at"].as_str()
            && latest.is_none_or(|previous: &Value| {
                previous["paid_at"]
                    .as_str()
                    .is_some_and(|previous| date > previous)
            })
        {
            latest = Some(payment);
        }
        if let Some(year) = payment["study_year"].as_u64() {
            let group = groups.entry(year).or_default();
            group.academic_year = group
                .academic_year
                .or_else(|| payment["academic_year"].as_str());
            group.count += 1;
            group.amount = group
                .amount
                .saturating_add(payment["amount"].as_i64().unwrap_or_default());
            group.stages.extend(payment["installment_stage"].as_u64());
        }
    }
    let latest = latest.map(|payment| {
        let keys = [
            "no",
            "paid_at",
            "paid_at_label",
            "category",
            "description",
            "amount",
            "amount_label",
            "installment_stage",
            "study_year",
            "academic_year",
        ];
        Value::Object(
            keys.into_iter()
                .map(|key| (key.into(), payment[key].clone()))
                .collect(),
        )
    });
    let groups: Vec<_> = groups.into_iter().map(|(year, group)| json!({
        "study_year": year, "academic_year": group.academic_year, "payment_count": group.count,
        "total_amount": group.amount, "total_amount_label": rupiah(group.amount), "stages_paid": group.stages
    })).collect();
    json!({
        "total_records": payments.len(), "total_paid_amount": total, "currency": "IDR",
        "latest_payment_label": payments.first().map(|payment| &payment["paid_at_label"]),
        "history_available": available, "portal_total_amount": portal_total,
        "portal_total_amount_label": portal_total.map(rupiah), "totals_match": portal_total.map(|portal| portal == total),
        "latest_payment": latest, "by_study_year": groups,
    })
}

const MAX_STUDY_YEAR: u32 = 10;
const MAX_STAGE: u32 = 12;
const STAGES_PER_YEAR: u32 = 4;

#[derive(Default)]
struct PaidStage<'a> {
    date: Option<NaiveDate>,
    label: Option<&'a str>,
    paid: Option<i64>,
    installment: Option<i64>,
}

fn in_range(value: &Value, max: u32) -> Option<u32> {
    let value = value.as_u64()?;
    (1..=u64::from(max))
        .contains(&value)
        .then_some(value as u32)
}

fn payment_stages(
    payments: &[Value],
    bills: &[Value],
    academic_year: Option<&str>,
) -> (Vec<Value>, Value) {
    let page_year = academic_year.and_then(|text| {
        let parts = re!(r"(\d{4})\s*/\s*(\d{4})").captures(text)?;
        let first = parts[1].parse::<i32>().ok()?;
        (parts[2].parse::<i32>().ok()? == first + 1).then_some(first)
    });
    let max_year = payments
        .iter()
        .chain(bills)
        .filter_map(|row| in_range(&row["study_year"], MAX_STUDY_YEAR))
        .max();
    let mut paid: BTreeMap<(u32, u32), PaidStage<'_>> = BTreeMap::new();
    let mut votes = BTreeMap::new();
    let mut latest_vote = None;
    for payment in payments {
        let (Some(year), Some(stage)) = (
            in_range(&payment["study_year"], MAX_STUDY_YEAR),
            in_range(&payment["installment_stage"], MAX_STAGE),
        ) else {
            continue;
        };
        let date = payment["paid_at"]
            .as_str()
            .and_then(|date| date.parse::<NaiveDate>().ok());
        let status = paid.entry((year, stage)).or_default();
        if let Some(value) = payment["amount"].as_i64() {
            status.paid = Some(status.paid.unwrap_or_default().saturating_add(value));
        }
        status.installment = status
            .installment
            .max(payment["installment_amount"].as_i64());
        if date > status.date || (status.date.is_none() && status.label.is_none()) {
            status.date = date;
            status.label = payment["paid_at_label"].as_str();
        }
        if let Some(date) = date {
            let start = [date.year() - 1, date.year()]
                .into_iter()
                .min_by_key(|candidate| {
                    let expected = NaiveDate::from_ymd_opt(*candidate, 9, 1)
                        .and_then(|date| {
                            date.checked_add_months(Months::new(
                                (stage.min(STAGES_PER_YEAR) - 1) * 3,
                            ))
                        })
                        .expect("valid payment-year date");
                    (date - expected).num_days().abs()
                })
                .expect("academic-year candidates");
            let entry = start - year as i32 + 1;
            *votes.entry(entry).or_insert(0) += 1;
            if latest_vote.is_none_or(|(previous, _)| date > previous) {
                latest_vote = Some((date, entry));
            }
        }
    }
    let entry_year = votes
        .iter()
        .max_by_key(|(year, count)| {
            (
                *count,
                latest_vote.is_some_and(|(_, latest)| latest == **year),
                *year,
            )
        })
        .map(|(year, _)| *year);
    let derived = page_year
        .zip(entry_year)
        .and_then(|(page, entry)| u32::try_from(page - entry + 1).ok())
        .filter(|year| {
            (1..=MAX_STUDY_YEAR).contains(year) && max_year.is_none_or(|max| *year >= max)
        });
    let (current, source) = if let Some(year) = derived {
        (Some(year), Some("academic_year"))
    } else {
        (max_year, max_year.map(|_| "records"))
    };
    let current_label = page_year
        .or_else(|| {
            entry_year
                .zip(current)
                .map(|(entry, year)| entry + year as i32 - 1)
        })
        .map(year_label);
    let mut billed = BTreeMap::<(u32, u32), Option<i64>>::new();
    for bill in bills {
        let (Some(year), Some(stage)) = (
            in_range(&bill["study_year"], MAX_STUDY_YEAR).or(current),
            in_range(&bill["installment_stage"], MAX_STAGE),
        ) else {
            continue;
        };
        let entry = billed.entry((year, stage)).or_default();
        if let Some(value) = bill["amount"].as_i64() {
            *entry = Some(entry.unwrap_or_default().saturating_add(value));
        }
    }
    let count = paid
        .keys()
        .chain(billed.keys())
        .map(|key| key.1)
        .max()
        .unwrap_or_default()
        .max(STAGES_PER_YEAR);
    let mut years = Vec::new();
    let mut current_paid = Vec::new();
    let mut stage1 = json!("unknown");
    let mut next = Value::Null;
    for year in 1..=current.max(max_year).unwrap_or_default() {
        let is_current = current == Some(year);
        let label = entry_year
            .map(|entry| year_label(entry + year as i32 - 1))
            .or_else(|| is_current.then(|| current_label.clone()).flatten());
        let latest = paid
            .range((year, 1)..=(year, count))
            .next_back()
            .map_or(0, |(key, _)| key.1);
        let mut stages = Vec::new();
        let (mut paid_count, mut unpaid_count, mut upcoming_count, mut unknown_count) =
            (0, 0, 0, 0);
        for stage in 1..=count {
            let payment = paid.get(&(year, stage));
            let bill = billed.get(&(year, stage));
            let totals = payment.and_then(|payment| payment.paid.zip(payment.installment));
            let fully_paid =
                totals.is_some_and(|(paid, installment)| installment > 0 && paid >= installment);
            let (status, reason) = if bill.is_some() && !fully_paid {
                unpaid_count += 1;
                ("unpaid", "in_bills")
            } else if payment.is_some() {
                paid_count += 1;
                ("paid", "in_history")
            } else if current.is_some_and(|current| year > current) {
                upcoming_count += 1;
                ("upcoming", "future_year")
            } else if current.is_some_and(|current| year < current) || stage < latest {
                unknown_count += 1;
                ("unknown", "not_recorded")
            } else {
                unknown_count += 1;
                ("unknown", "no_deadline")
            };
            if is_current {
                if status == "paid" {
                    current_paid.push(stage);
                }
                if stage == 1 {
                    stage1 = match status {
                        "paid" => json!(true),
                        "unpaid" => json!(false),
                        _ => stage1,
                    };
                }
                if next.is_null() && status != "paid" && reason != "not_recorded" {
                    next = json!({"study_year": year, "academic_year": label, "stage": stage, "status": status, "reason": reason, "deadline": null});
                }
            }
            stages.push(json!({
                "stage": stage, "status": status, "reason": reason,
                "paid_at": payment.and_then(|payment| payment.date).map(|date| date.to_string()),
                "paid_at_label": payment.and_then(|payment| payment.label), "paid_amount": payment.and_then(|payment| payment.paid),
                "installment_amount": payment.and_then(|payment| payment.installment),
                "is_partial": totals.is_some_and(|(paid, installment)| paid < installment),
                "bill_amount": bill.copied().flatten(), "deadline": null,
            }));
        }
        years.push(json!({
            "study_year": year, "academic_year": label, "is_current": is_current, "paid_count": paid_count,
            "unpaid_count": unpaid_count, "upcoming_count": upcoming_count, "unknown_count": unknown_count, "stages": stages,
        }));
    }
    (
        years,
        json!({
            "current_study_year": current, "current_study_year_source": source, "current_academic_year": current_label,
            "stages_per_year": count, "current_year_stages_paid": current_paid, "stage1_paid_for_current_year": stage1, "next_stage": next,
        }),
    )
}

fn year_label(start: i32) -> String {
    format!("{start}/{}", start + 1)
}

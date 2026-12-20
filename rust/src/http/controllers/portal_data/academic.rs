use super::*;
use crate::http::requests::{PortalKrsDetailRequest, PortalTranscriptRequest};

pub(crate) async fn krs(request: Request) -> Response {
    handle(&request, "Gagal memuat KRS", async |context| {
        let mut read = context.read("krs", Value::Null).await?;
        let advising = context.secondary("advising", Value::Null).await?;
        let announcements = context.secondary("announcements", Value::Null).await?;
        let mut data = read.data.unwrap_or_default();
        if let Some(fields) = data.as_object_mut() {
            fields.remove("registration_form");
        }
        data["insights"] = krs_insights(&data, &advising.data.unwrap_or_default(), &announcements.data.unwrap_or_default());
        strip_write_links(&mut data);
        read.meta["insight_sources"] = json!({"advising": advising.meta["status"], "announcements": announcements.meta["status"]});
        Ok(success("KRS retrieved successfully", json!({"data": data}), read.meta))
    }).await
}

fn krs_insights(krs: &Value, advising: &Value, announcements: &Value) -> Value {
    let found = krs["found"] == true;
    let parsed_status = &krs["status"];
    let (code, label) = match parsed_status["code"].as_str().filter(|_| found) {
        Some("pending_dpa") => ("pending_dpa", "Menunggu validasi DPA"),
        Some("validated") => ("validated", "Sudah divalidasi DPA"),
        Some("not_submitted") => ("not_submitted", "KRS belum diajukan"),
        _ => ("unknown", "Status KRS belum terbaca"),
    };
    static HER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)her[\s.-]*regis").unwrap());
    let announcements = rows(&announcements["items"])
        .iter()
        .filter(|item| {
            item["title"]
                .as_str()
                .is_some_and(|title| HER.is_match(title))
        })
        .flat_map(|item| {
            rows(&item["deadlines"])
                .iter()
                .filter(|deadline| deadline["type"] == "period")
                .map(move |deadline| {
                    (
                        "her_registrasi",
                        &deadline["start"],
                        &deadline["date"],
                        "announcement",
                        Some("announcement"),
                        item["id"].as_str(),
                    )
                })
        });
    let periods = rows(&krs["periods"])
        .iter()
        .filter(|period| period.is_object())
        .map(|period| {
            (
                period["kind"].as_str().unwrap_or("krs"),
                &period["start"],
                &period["end"],
                "credit",
                period["source_ref"].as_str(),
                None,
            )
        });
    let today = local_today();
    let mut seen = std::collections::HashSet::new();
    let mut periods: Vec<_> = periods.chain(announcements).filter_map(|(kind, start, end, source, source_ref, announcement_id)| {
        let start = start.as_str()?.parse::<chrono::NaiveDate>().ok()?;
        let end = end.as_str()?.parse::<chrono::NaiveDate>().ok()?;
        let past = end < today;
        if end < start || (source == "announcement" && past) || !seen.insert((kind, start, end)) {
            return None;
        }
        let upcoming = start > today;
        let label = match kind {
            "her_registrasi" => "Her-registrasi & pengisian KRS",
            "perwalian_perbaikan" => "Perwalian & perbaikan KRS",
            _ => "Pengisian KRS",
        };
        Some(json!({
            "kind":kind,"label":label,"start":start.to_string(),"end":end.to_string(),"source":source,
            "source_ref":source_ref,"announcement_id":announcement_id,"is_open": !past && !upcoming, "is_upcoming":upcoming,
            "is_past":past, "days_left":(!past).then(|| (end-today).num_days()),"days_until_start":upcoming.then(|| (start-today).num_days())
        }))
    }).collect();
    periods.sort_by(|a, b| {
        (a["start"].as_str(), a["end"].as_str()).cmp(&(b["start"].as_str(), b["end"].as_str()))
    });
    let submitted = matches!(code, "pending_dpa" | "validated");
    let priorities = if submitted {
        ["perwalian_perbaikan", "krs", "her_registrasi"]
    } else {
        ["her_registrasi", "krs", "perwalian_perbaikan"]
    };
    let active = priorities.iter().find_map(|kind| {
        periods
            .iter()
            .filter(|period| period["is_open"] == true && period["kind"] == *kind)
            .min_by_key(|period| period["end"].as_str())
    });
    let open = periods.iter().any(|period| period["is_open"] == true);
    let next = periods.iter().find(|period| period["is_upcoming"] == true);
    let contact = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|value| !matches!(*value, "" | "-"))
            .map(str::to_owned)
    };
    let advisor = [("advising", &advising["dpa"]), ("credit", &krs["dpa"])]
        .into_iter()
        .find(|(_, value)| {
            value
                .as_object()
                .is_some_and(|fields| fields.values().any(|field| contact(field).is_some()))
        });
    let period_state = if open || submitted {
        "done"
    } else if next.is_some() {
        "todo"
    } else {
        "unknown"
    };
    let tracker = match code {
        "not_submitted" => [if open { "current" } else { "todo" }, "todo", "todo"],
        "pending_dpa" => ["done", "current", "todo"],
        "validated" => ["done", "done", "done"],
        _ => ["unknown", "unknown", "unknown"],
    };
    json!({
        "status":{"code":code,"label":parsed_status["label"].as_str().filter(|label| !label.is_empty()).unwrap_or(label),"raw_text":parsed_status["raw_text"].as_str()},
        "periods":periods, "active_period":active, "next_period":next, "is_period_open":open,
        "dpa": advisor.map(|(_, advisor)| json!({"name":contact(&advisor["name"]),"nidn":contact(&advisor["nidn"]),"phone":contact(&advisor["phone"]),"whatsapp":contact(&advisor["whatsapp"]),"email":contact(&advisor["email"])})),
        "dpa_source":advisor.map(|(source, _)| source), "latest_krs_id":advising["latest_krs_id"].as_i64(),
        "tracker":[
            {"key":"period_open","label":"Periode KRS dibuka","state":period_state},
            {"key":"submitted","label":"KRS diajukan","state":tracker[0]},
            {"key":"validation","label":"Menunggu validasi DPA","state":tracker[1]},
            {"key":"validated","label":"Tervalidasi DPA","state":tracker[2]},
        ],
        "study_load": (found && krs["totals"].is_object()).then(|| json!({"courses":krs["totals"]["courses"].as_i64().unwrap_or_default(),"sks":krs["totals"]["sks"].as_i64().unwrap_or_default()})),
    })
}

pub(crate) async fn grades(request: Request) -> Response {
    handle(&request, "Gagal memuat nilai", async |context| {
        let read = context.read("grades", Value::Null).await?;
        let krs = context
            .secondary("krs", Value::Null)
            .await?
            .data
            .unwrap_or_default();
        let mut data = read.data.unwrap_or_default();
        let print_available = data
            .as_object_mut()
            .and_then(|fields| fields.remove("transcript_print_url"))
            .is_some_and(|value| value.is_string());
        data["transcript_print_available"] = json!(print_available);
        data["krs_validation"] =
            if krs["found"] == true && (krs["status"].is_object() || krs["status"].is_array()) {
                krs["status"].clone()
            } else {
                Value::Null
            };
        Ok(success(
            "Grades retrieved successfully",
            json!({"data": data}),
            read.meta,
        ))
    })
    .await
}

pub(crate) async fn krs_detail(request: Request) -> Response {
    if !request
        .route("id")
        .is_some_and(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return error("Halaman tidak ditemukan.", 404, true);
    }
    let form = match validate_query::<PortalKrsDetailRequest>(&request, &["id"]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat detail KRS", async |context| {
        let advising = context.portal.repository.read(&context.access, &DatasetKey::unparameterized("advising"), false).await?.data.unwrap_or_default();
        let history: Vec<_> = advising["krs_history"].as_array().into_iter().flatten().filter(|entry| entry.is_object()).collect();
        let Some(position) = history.iter().position(|row| {
            row["krs_id"].as_i64().or_else(|| row["krs_id"].as_str()?.parse().ok()) == Some(form.id)
        }) else {
            return Ok(krs_error("KRS tidak ditemukan di riwayat KRS kamu.", "not_in_history"));
        };
        let params = json!({"id": form.id});
        let mut read = context.read("krs_detail", params.clone()).await?;
        let mut data = read.data.unwrap_or_default();
        if data["found"] != true {
            context.portal.repository.snapshots.forget(context.access.owner(), &key("krs_detail", params)).await?;
            return Ok(krs_error("KRS ini tidak terbaca di portal. Coba lagi beberapa saat.", "unreadable"));
        }
        strip_write_links(&mut data);
        data["history"] = history[position].clone();
        data["navigation"] = json!({
            "newer_krs_id": position.checked_sub(1).and_then(|index| history[index]["krs_id"].as_i64()),
            "older_krs_id": history.get(position + 1).and_then(|row| row["krs_id"].as_i64()),
            "is_latest": advising["latest_krs_id"] == form.id
        });
        read.meta["krs_id"] = json!(form.id);
        Ok(success("KRS detail retrieved successfully", json!({"data": data}), read.meta))
    }).await
}

fn krs_error(message: &str, reason: &str) -> Response {
    let mut body = error_envelope(message, true);
    body["reason"] = json!(reason);
    Response::new(Json(body)).with_status(404)
}

pub(crate) async fn transcript(request: Request) -> Response {
    let form = match validate_query::<PortalTranscriptRequest>(&request, &[]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat transkrip", async |context| {
        let grades = context.read("grades", Value::Null).await?;
        let krs = context.secondary("krs", Value::Null).await?.data.unwrap_or_default();
        let grades_data = grades.data.unwrap_or_default();
        let summary = &grades_data["summary"];
        let official = &summary["official"];
        let computed = &summary["computed"];
        let progress = &summary["progress"];
        let quality = summary["quality_points_total"].as_f64()
            .or_else(|| computed["quality_points_total"].as_f64()).unwrap_or_default();
        let sks = official["sks_total"].as_i64().or_else(|| computed["sks_total"].as_i64());
        let simulation = form.target_ipk.zip(form.next_sks).zip(sks).map(|((target, next), sks)| {
            let current = (sks > 0).then(|| (quality / sks as f64 * 100.0).round() / 100.0);
            let needed = (target * (sks + next) as f64 - quality) / next as f64;
            let required = ((needed.max(0.0) * 1e8).round() / 1e6).ceil() / 100.0;
            json!({
                "target_ipk": target, "current_ipk": current, "additional_sks": next,
                "required_ips": required, "achievable": required <= 4.0,
                "already_reached": current.is_some_and(|current| current >= target)
            })
        });
        let config = laravel::config();
        let target_sks = progress["target_sks"].as_u64().unwrap_or(u64::from(config.section::<PortalConfig>().academic.target_sks));
        let conversion = &grades_data["conversion"];
        let counts = &official["letter_counts"];
        let payload = json!({
            "summary": {
                "ipk": summary["ipk"], "source": summary["source"].as_str().unwrap_or("computed"),
                "sks_passed": summary["sks_passed"].as_i64().unwrap_or_default(),
                "conversion_sks": summary["conversion_sks"].as_i64().unwrap_or_default(),
                "sks_total": sks, "quality_points_total": quality, "predicate_estimate": summary["predicate_estimate"],
                "mismatch": summary["mismatch"] == true, "mismatch_fields": empty_array(&summary["mismatch_fields"]),
                "official": official,
            },
            "progress": empty_array(progress), "target_sks": target_sks, "remaining_sks": progress["remaining_sks"],
            "current_load": current_load(&grades_data, &krs),
            "conversion": {
                "status": conversion["status"].as_str().unwrap_or("skipped"), "sks": conversion["sks"].as_i64().unwrap_or_default(),
                "course_count": conversion["course_count"].as_i64().unwrap_or_default(),
                "already_graded_codes": empty_array(&conversion["already_graded_codes"]),
            },
            "transcript": empty_array(&grades_data["transcript"]), "ips_series": empty_array(&computed["ips_series"]),
            "latest_ips": computed["latest_ips"],
            "letter_counts": if counts.as_object().is_some_and(|fields| !fields.is_empty()) { counts.clone() } else { empty_array(&computed["letter_counts"]) },
            "low_grades": {
                "d_courses": empty_array(&computed["d_courses"]), "e_courses": empty_array(&computed["e_courses"]),
                "low_grade_courses": empty_array(&computed["low_grade_courses"]), "repeated_courses": empty_array(&computed["repeated_courses"]),
            },
            "excluded_semesters": empty_array(&computed["excluded_semesters"]), "simulation": simulation,
            "is_partial": grades_data["sources"]["is_partial"] == true,
            "transcript_print_available": grades_data["transcript_print_url"].is_string(),
            "extracted_at": grades_data["extracted_at"],
        });
        Ok(success("Transcript retrieved successfully", json!({"data": payload}), grades.meta))
    }).await
}

fn current_load(grades: &Value, krs: &Value) -> Value {
    use std::collections::{BTreeMap, BTreeSet};
    if krs["found"] != true || !krs["totals"].is_object() {
        return Value::Null;
    }
    let course_key = |course: &Value| {
        let code = course["code"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_uppercase();
        let name = course["name"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if !code.is_empty() {
            Some(code)
        } else if !name.is_empty() {
            Some(name)
        } else {
            None
        }
    };
    let mut krs_courses = BTreeMap::new();
    for course in rows(&krs["courses"]) {
        if let Some(key) = course_key(course) {
            krs_courses
                .entry(key)
                .or_insert_with(|| course["sks"].as_i64().unwrap_or_default().max(0));
        }
    }
    let mut graded = BTreeSet::new();
    if let Some(latest) = rows(&grades["semesters"])
        .iter()
        .filter(|semester| {
            semester["semester"].as_str() != Some("T")
                && semester["semester_type"].as_str() != Some("conversion")
        })
        .max_by_key(|semester| semester["semester"].as_i64().unwrap_or_default())
    {
        let courses = rows(&latest["courses"]);
        let keys: BTreeSet<_> = courses.iter().filter_map(course_key).collect();
        if !keys.is_empty() && krs_courses.keys().eq(keys.iter()) {
            graded.extend(
                courses
                    .iter()
                    .filter(|course| {
                        matches!(
                            course["grade"].as_str(),
                            Some("A" | "B" | "C" | "D" | "E" | "AB" | "BC" | "CD")
                        )
                    })
                    .filter_map(course_key),
            );
        }
    }
    let graded_sks: i64 = graded.iter().filter_map(|key| krs_courses.get(key)).sum();
    json!({
        "sks": (krs["totals"]["sks"].as_i64().unwrap_or_default() - graded_sks).max(0),
        "courses": (krs["totals"]["courses"].as_i64().unwrap_or_default() - graded.len() as i64).max(0),
        "graded_courses": graded.len(),
    })
}

use super::*;

pub(crate) async fn finance_summary(request: Request) -> Response {
    handle(
        &request,
        "Gagal memuat ringkasan keuangan",
        async |context| {
            let mut read = context.read("payments", Value::Null).await?;
            let portal = context.secondary("portal_context", Value::Null).await?;
            let announcements = context.secondary("announcements", Value::Null).await?;
            let portal_data = portal.data.unwrap_or_default();
            let announcement_data = announcements.data.unwrap_or_default();
            read.meta["notice_sources"] = json!({
                "portal_context": portal.meta["status"],
                "announcements": announcements.meta["status"],
            });
            let data = finance_payload(
                &read.data.unwrap_or_default(),
                [&portal_data["notice"], &announcement_data["notice"]],
            );
            Ok(success(
                "Finance summary retrieved successfully",
                json!({"data": data}),
                read.meta,
            ))
        },
    )
    .await
}

pub(super) fn finance_payload(payments: &Value, notices: [&Value; 2]) -> Value {
    let bills = rows(&payments["outstanding_bills"]);
    let summary = &payments["summary"];
    let outstanding = outstanding_summary(&payments["outstanding_summary"], bills.len());
    let stages = &payments["payment_stage_summary"];
    let paid = rows(&stages["current_year_stages_paid"]);
    let deadline = notices.into_iter().find_map(payment_deadline);
    let mut current_year = rows(&payments["payment_stages"])
        .iter()
        .find(|year| year["is_current"] == true)
        .cloned()
        .unwrap_or_default();
    let mut next_stage = stages["next_stage"].clone();
    if let Some(deadline) = &deadline
        && let Some(stage) = deadline["stage"].as_u64()
        && let Some(stages) = current_year.get_mut("stages").and_then(Value::as_array_mut)
        && let Some(row) = stages.iter_mut().find(|row| row["stage"] == stage)
    {
        row["deadline"] = deadline["date"].clone();
        let upcoming = row["status"] == "unknown" && row["reason"] == "no_deadline";
        if upcoming {
            row["status"] = json!("upcoming");
            row["reason"] = json!("deadline_ahead");
            current_year["unknown_count"] = json!(
                current_year["unknown_count"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_sub(1)
            );
            current_year["upcoming_count"] =
                json!(current_year["upcoming_count"].as_u64().unwrap_or_default() + 1);
        }
        if next_stage["stage"] == stage {
            next_stage["deadline"] = deadline["date"].clone();
            if upcoming {
                next_stage["status"] = json!("upcoming");
                next_stage["reason"] = json!("deadline_ahead");
            }
        }
    }
    json!({
        "outstanding_summary": outstanding, "outstanding_bills": bills,
        "has_outstanding": outstanding["has_outstanding"], "outstanding_total": outstanding["total_amount"],
        "outstanding_total_label": outstanding["total_amount_label"], "current_study_year": stages["current_study_year"],
        "current_academic_year": stages["current_academic_year"], "current_year": current_year,
        "current_year_stages_paid": paid, "stage1_paid_for_current_year": stages.get("stage1_paid_for_current_year").cloned().unwrap_or(json!("unknown")),
        "next_stage": next_stage, "active_deadline": deadline.filter(|deadline| !paid.contains(&deadline["stage"])),
        "latest_payment": summary["latest_payment"], "total_paid_amount": summary["total_paid_amount"],
        "portal_total_amount": summary["portal_total_amount"], "portal_total_amount_label": summary["portal_total_amount_label"],
        "history_available": summary["history_available"] == true, "extracted_at": payments["extracted_at"],
    })
}

pub(super) fn outstanding_summary(summary: &Value, bills: usize) -> Value {
    let status = summary["status"]
        .as_str()
        .filter(|status| matches!(*status, "clear" | "outstanding"))
        .unwrap_or("unknown");
    let known = status != "unknown";
    json!({
        "status": status, "has_outstanding": known.then_some(status == "outstanding"),
        "total_amount": known.then(|| summary["total_amount"].as_i64()).flatten(),
        "total_amount_label": known.then(|| summary["total_amount_label"].as_str()).flatten(),
        "count": if known { summary["count"].as_u64().unwrap_or(bills as u64) } else { bills as u64 },
        "rows_sum_matches_total": known.then(|| summary["rows_sum_matches_total"].as_bool()).flatten(),
    })
}

fn payment_deadline(notice: &Value) -> Option<Value> {
    let text = notice["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())?;
    static PAYMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)pembayaran|bayar|tagihan|\bukt\b|keuangan|lunas").unwrap()
    });
    if notice["kind"] != "payment" && !PAYMENT.is_match(text) {
        return None;
    }
    let date = rows(&notice["dates"])
        .iter()
        .filter_map(|date| date.as_str()?.parse::<chrono::NaiveDate>().ok())
        .max()?;
    let days_left = (date - local_today()).num_days();
    if days_left < 0 {
        return None;
    }
    let stage = notice_stage(text);
    Some(
        json!({"stage":stage,"date":date.to_string(),"days_left":days_left,"is_future":true,"text":text,"source":"portal_notice"}),
    )
}

pub(super) fn notice_stage(text: &str) -> Option<u64> {
    static STAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)tahap\s*(?:ke[\s-]*)?(\d{1,2})").unwrap());
    STAGE.captures(text)?.get(1)?.as_str().parse().ok()
}

pub(crate) async fn thesis(request: Request) -> Response {
    handle(&request, "Gagal memuat data skripsi", async |context| {
        let mut read = context.read("thesis", Value::Null).await?;
        let krs = context.secondary("krs", Value::Null).await?;
        let krs_data = krs.data.unwrap_or_default();
        let mut data = read.data.unwrap_or_default();
        strip_write_links(&mut data);
        static THESIS_COURSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:skripsi|tugas akhir)\b").unwrap());
        let known = krs_data["found"] == true && krs_data["courses"].is_array();
        let course = known.then(|| rows(&krs_data["courses"]).iter().find(|course| course["name"].as_str().is_some_and(|name| THESIS_COURSE.is_match(name)))).flatten();
        data["krs_hint"] = json!({
            "has_thesis_course": known.then_some(course.is_some()),
            "course": course.map(|course| json!({"code":course["code"].as_str(),"name":course["name"]})),
            "awaiting_status": course.is_some() && data["status"]["state"] == "not_enrolled",
        });
        read.meta["insight_sources"] = json!({"krs":krs.meta["status"]});
        Ok(success("Thesis data retrieved successfully", json!({"data": data}), read.meta))
    }).await
}

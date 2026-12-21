use super::*;

pub(crate) async fn thesis_readiness(request: Request) -> Response {
    handle(&request, "Gagal menghitung kesiapan skripsi", async |context| {
        let thesis = context.secondary("thesis", Value::Null).await?;
        let grades = context.secondary("grades", Value::Null).await?;
        let payments = context.secondary("payments", Value::Null).await?;
        let sources = json!({"thesis":thesis.meta["status"],"grades":grades.meta["status"],"payments":payments.meta["status"]});
        let reads = [&thesis, &grades, &payments];
        let status = ["failed","pending","missing","syncing"].into_iter().find(|status| reads.iter().any(|read| read.meta["status"] == *status)).unwrap_or("synced");
        let oldest = reads.iter().filter_map(|read| {
            let text = read.meta["synced_at"].as_str()?;
            Some((text.parse::<jiff::Timestamp>().ok()?, text))
        }).min_by_key(|(time, _)| *time).map(|(_, text)| text);
        let data = evaluate(thesis.data.as_ref().unwrap_or(&Value::Null), grades.data.as_ref().unwrap_or(&Value::Null), payments.data.as_ref().unwrap_or(&Value::Null));
        Ok(success("Thesis readiness evaluated successfully", json!({"data":data}), json!({"data_origin":"snapshot","status":status,"synced_at":oldest,"sources":sources})))
    }).await
}

fn evaluate(thesis: &Value, grades: &Value, payments: &Value) -> Value {
    let config = laravel::config();
    let defaults = &config.section::<PortalConfig>().thesis.default_thresholds;
    let level = thesis["student"]["jenjang"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let known = matches!(level.as_str(), "S1" | "D3");
    let level = if known { level.as_str() } else { "S1" };
    let thresholds = &thesis["thresholds"];
    let min_sks = thresholds["min_sks"][level]
        .as_i64()
        .unwrap_or_else(|| i64::from(defaults.min_sks[level]));
    let min_ipk = thresholds["min_ipk"].as_f64().unwrap_or(defaults.min_ipk);
    let max_d = thresholds["max_d"]
        .as_i64()
        .unwrap_or(i64::from(defaults.max_d));
    let allow_e = thresholds["allow_e"].as_bool().unwrap_or(defaults.allow_e);
    let summary = &grades["summary"];
    let available = grades["found"] == true && summary.is_object();
    let sks = available
        .then(|| {
            summary["official"]["sks_total"]
                .as_i64()
                .map(|sks| sks + summary["conversion_sks"].as_i64().unwrap_or_default())
                .or_else(|| summary["sks_passed"].as_i64())
        })
        .flatten();
    let ipk = available
        .then(|| {
            summary["official"]["ipk"]
                .as_f64()
                .or_else(|| summary["ipk"].as_f64())
        })
        .flatten();
    let semesters = rows(&grades["semesters"]);
    let graded = |course: &&Value| course["is_graded"] == true;
    let courses: Vec<_> = if available {
        semesters
            .iter()
            .flat_map(|semester| rows(&semester["courses"]))
            .filter(graded)
            .collect()
    } else {
        Vec::new()
    };
    let d: Vec<_> = courses
        .iter()
        .copied()
        .filter(|course| matches!(course["letter"].as_str(), Some("D" | "D+")))
        .collect();
    let e: Vec<_> = courses
        .iter()
        .copied()
        .filter(|course| course["letter"] == "E")
        .collect();
    let term_count = semesters
        .iter()
        .filter(|semester| {
            rows(&semester["courses"])
                .iter()
                .any(|course| course["is_graded"] == true)
        })
        .count();
    let average = available
        .then(|| {
            summary["progress"]["average_sks_per_semester"]
                .as_f64()
                .or_else(|| {
                    (term_count > 0).then(|| {
                        (courses
                            .iter()
                            .filter_map(|course| course["sks"].as_f64())
                            .sum::<f64>()
                            / term_count as f64
                            * 10.0)
                            .round()
                            / 10.0
                    })
                })
        })
        .flatten();
    let remaining = sks.map(|sks| (min_sks - sks).max(0));
    let estimate = remaining.and_then(|remaining| {
        if remaining == 0 {
            Some(0)
        } else {
            average
                .filter(|avg| *avg > 0.0)
                .map(|avg| (remaining as f64 / avg).ceil() as i64)
        }
    });
    let percent = sks
        .map(|sks| ((sks as f64 / min_sks.max(1) as f64 * 100.0).min(100.0) * 10.0).round() / 10.0);
    let state = |pass| match pass {
        Some(true) => "passed",
        Some(false) => "failed",
        None => "unknown",
    };
    let item = |key, label, status, current: Value, target: Value, hint: Option<String>| {
        json!({
            "key":key,"kind":if status == "manual" {"manual"} else {"auto"},"label":label,"status":status,"current":current,"target":target,"hint":hint,
        })
    };
    let unknown = || Some("Nilai belum tersinkron dari portal.".to_owned());
    let d_count = (!courses.is_empty()).then_some(d.len() as i64);
    let e_count = (!courses.is_empty()).then_some(e.len());
    let ipk_pass = ipk.map(|ipk| ipk + 0.000001 >= min_ipk);
    let bill = &payments["outstanding_summary"];
    let items = [
        item("sks","SKS lulus",state(remaining.map(|sks| sks == 0)),json!(sks),json!(min_sks), match remaining {
            None => unknown(), Some(0) => None, Some(remaining) => Some(format!("Kurang {remaining} SKS lagi.{}", estimate.map(|estimate| format!(" Perkiraan {estimate} semester lagi dengan rata-rata SKS-mu.")).unwrap_or_default())),
        }),
        item("ipk","IPK",state(ipk_pass),json!(ipk),json!(min_ipk),match ipk {
            None => Some("IPK belum tersinkron dari portal.".into()),
            Some(ipk) if ipk_pass == Some(false) => Some(format!("Butuh kenaikan {} poin IPK. Coba simulasi target di halaman Transkrip.", format!("{:.2}",min_ipk-ipk).replace('.',","))),
            _ => None,
        }),
        item("nilai_d","Nilai D",state(d_count.map(|count| count <= max_d)),json!(d_count),json!(max_d),match d_count {
            None => unknown(), Some(count) if count > max_d => Some(format!("Ulang {} MK bernilai D di Semester Pendek atau semester berikutnya.", count-max_d)), _ => None,
        }),
        item("nilai_e","Nilai E",state(e_count.map(|count| count == 0 || allow_e)),json!(e_count),json!(0),match e_count {
            None => unknown(), Some(count) if count > 0 && !allow_e => Some("Semua MK bernilai E harus diulang sampai lulus.".into()), _ => None,
        }),
        item("keuangan","Administrasi keuangan",if bill["status"] == "outstanding" {"failed"} else {"unknown"},bill["total_amount_label"].as_str().filter(|_| bill["status"] == "outstanding").map_or(Value::Null, |label| json!(label)),Value::Null,Some(if bill["status"] == "outstanding" {
            "Masih ada tagihan. Lunasi dulu sebelum mendaftar skripsi."
        } else if payments.is_null() { "Data keuangan belum tersinkron." } else { "Portal tidak menyatakan administrasi keuangan sudah beres; pastikan ke bagian keuangan." }.into())),
        item("lembar_pengesahan","Lembar pengesahan ditandatangani pembimbing","manual",Value::Null,Value::Null,None),
        item("naskah","Naskah skripsi (hardcopy dan softcopy)","manual",Value::Null,Value::Null,None),
        item("jadwal_ujian","Jadwal ujian akhir dari program studi","manual",Value::Null,Value::Null,None),
    ];
    let count = |status| items.iter().filter(|item| item["status"] == status).count();
    let ready = if items[..4].iter().any(|item| item["status"] == "failed") {
        Some(false)
    } else if items[..4].iter().any(|item| item["status"] == "unknown") {
        None
    } else {
        Some(true)
    };
    let mut warnings = Vec::new();
    if ipk_pass == Some(true) && ipk.is_some_and(|ipk| ipk - min_ipk < 0.1) {
        warnings.push(json!({"key":"ipk_near_minimum","message":"IPK-mu tipis di atas batas minimal. Jaga nilai semester ini."}));
    }
    if max_d > 0 && d_count == Some(max_d) {
        warnings.push(json!({"key":"d_at_limit","message":"Nilai D sudah di batas maksimal. Satu nilai D lagi membuatmu belum memenuhi syarat."}));
    }
    json!({
        "jenjang":level,"jenjang_source": if known {"portal"} else {"default"},"threshold_source":thesis["threshold_source"].as_str().unwrap_or("default"),
        "thresholds":{"min_sks":min_sks,"min_ipk":min_ipk,"max_d":max_d,"allow_e":allow_e},"checklist_items":items,
        "summary":{"passed":count("passed"),"failed":count("failed"),"unknown":count("unknown"),"manual":count("manual"),"automatic_total":5,"academic_ready":ready,"progress_percent":percent},
        "sks_progress":{"current":sks,"target":min_sks,"remaining":remaining,"percent":percent},"courses":{"d":d,"e":e},
        "insights":{"semesters_to_min_sks":estimate,"average_sks_per_semester":average,"warnings":warnings},"grades_available":available,
    })
}

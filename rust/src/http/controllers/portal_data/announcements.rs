use chrono::NaiveDate;
use sha1::{Digest, Sha1};

use super::*;
use crate::{
    extractors::announcement::stable_id_of, http::requests::PortalAnnouncementRequest,
    models::PortalArchiveVersion,
};

pub(crate) async fn announcements(request: Request) -> Response {
    let args: PortalAnnouncementRequest = match validate_query(&request, &[]) {
        Ok(args) => args,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat pengumuman", async |context| {
        let today = local_today();
        let (mut read, earlier) = if let Some(page) = args.page {
            let feed = context
                .peek("announcements", Value::Null)
                .await?
                .data
                .unwrap_or_default();
            let mut earlier = rows(&feed["items"]).to_vec();
            let first = feed["paging"]["pages_loaded"]
                .as_i64()
                .unwrap_or(1)
                .saturating_add(1)
                .max(1);
            for previous in first..page {
                let data = context
                    .peek("announcement_page", page_params(previous, &feed))
                    .await?
                    .data
                    .unwrap_or_default();
                let items = distinct(rows(&data["items"]), &earlier);
                earlier.extend(items);
            }
            let mut read = context
                .read("announcement_page", page_params(page, &feed))
                .await?;
            read.meta["page"] = json!(page);
            (read, earlier)
        } else {
            (
                context.read("announcements", Value::Null).await?,
                Vec::new(),
            )
        };
        let mut data = read.data.take().unwrap_or_default();
        let mut items = distinct(rows(&data["items"]), &earlier);
        items.retain(Value::is_object);
        items.iter_mut().for_each(|item| prepare_item(item, today));
        let mut paging = data["paging"].take();
        if args.page.is_some()
            && let Some(fields) = paging.as_object_mut()
        {
            fields.remove("previous_url");
            fields.remove("next_url");
        }
        let mut notice = data["notice"].take();
        if notice.is_object() {
            let future = rows(&notice["dates"])
                .iter()
                .any(|value| date(value).is_some_and(|date| date >= today));
            notice["is_future"] = json!(future);
            let stage = super::campus::notice_stage(notice["text"].as_str().unwrap_or_default());
            let mut stage_paid = None;
            if let Some(stage) = stage {
                let payment = context.secondary("payments", Value::Null).await?;
                if let Some(payment) = payment.data {
                    stage_paid = Some(
                        rows(&payment["payment_stage_summary"]["current_year_stages_paid"])
                            .iter()
                            .any(|value| value == stage),
                    );
                }
            }
            notice["stage_paid"] = json!(stage_paid);
        }
        let upcoming: Vec<_> = if args.page.is_some() {
            Vec::new()
        } else {
            rows(&data["upcoming_deadlines"])
                .iter()
                .filter_map(|deadline| {
                    let end = date(&deadline["date"]).filter(|end| *end >= today)?;
                    let mut deadline = deadline.clone();
                    deadline["days_left"] = json!((end - today).num_days());
                    deadline["is_ongoing"] =
                        json!(date(&deadline["start"]).is_some_and(|start| start <= today));
                    Some(deadline)
                })
                .collect()
        };
        Ok(success(
            "Announcements retrieved successfully",
            json!({"data": {
                "items": items, "paging": paging, "notice": notice, "upcoming_deadlines": upcoming,
                "mode": if args.page.is_some() { "page" } else { "feed" },
            }}),
            read.meta,
        ))
    })
    .await
}

pub(crate) async fn announcement_detail(request: Request) -> Response {
    let Some(id) = request.route("id").filter(|id| {
        id.len() == 40
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) else {
        return error("Halaman tidak ditemukan.", 404, true);
    };
    handle(&request, "Gagal memuat pengumuman", async |context| {
        let read = context.read("announcements", Value::Null).await?;
        let feed = read.data.unwrap_or_default();
        let mut items = rows(&feed["items"]).to_vec();
        let mut meta = read.meta;
        let mut ids = vec![id.to_string()];
        let mut item = find(&items, &ids);
        let mut archived = None;
        if item.is_none() {
            let versions = context.portal.repository.archive.versions(context.access.owner(), "announcements", None).await?;
            for version in versions.into_iter().filter(|version| version.status == PortalArchiveVersion::STATUS_TRUSTED) {
                if let Some(copy) = find(rows(&version.payload.into_inner()["items"]), &ids) {
                    if let Some(stable) = stable_id_of(&copy).filter(|stable| !ids.contains(stable)) {
                        ids.push(stable);
                    }
                    item = find(&items, &ids);
                    archived = Some((copy, version.last_seen_at));
                    break;
                }
            }
        }
        let first = feed["paging"]["pages_loaded"].as_i64().unwrap_or(1).saturating_add(1).max(1);
        let last = feed["paging"]["last_page"].as_i64().unwrap_or(0).min(500);
        let mut missing = false;
        let mut failed = false;
        if item.is_none() {
            for page in first..=last {
                let params = page_params(page, &feed);
                let next = if page - first < 4 { context.read("announcement_page", params).await } else { context.peek("announcement_page", params).await };
                match next {
                    Ok(next) => {
                        let page_data = next.data.unwrap_or_default();
                        let page_items = rows(&page_data["items"]);
                        if page_items.is_empty() || page_data["paging"]["out_of_range"] == true { break; }
                        let page_items = distinct(page_items, &items);
                        item = find(&page_items, &ids);
                        if item.is_some() {
                            meta = next.meta;
                            meta["page"] = json!(page);
                            break;
                        }
                        items.extend(page_items);
                    }
                    Err(SnapshotError::Offline) => { missing = true; break; }
                    Err(err @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(err),
                    Err(_) => { failed = true; break; }
                }
            }
        }
        if item.is_none() && let Some((copy, seen_at)) = archived {
            item = Some(copy);
            meta = json!({"data_origin":"archive","synced_at":seen_at.map(|date| date.to_string()),
                "status": if context.access.is_offline() { "offline" } else if failed { "failed" } else { "synced" }});
        }
        if let Some(mut item) = item {
            prepare_item(&mut item, local_today());
            return Ok(success("Announcement retrieved successfully", json!({"data":item}), meta));
        }
        if missing { return Err(SnapshotError::Offline); }
        if failed {
            return Ok(error("Pengumuman ini tidak ada di halaman terbaru, dan portal belum bisa dihubungi untuk mencarinya. Coba lagi beberapa saat.", 503, true));
        }
        Ok(error("Pengumuman tidak ditemukan. Bisa jadi sudah diperbarui atau dihapus di portal, atau sudah terlalu lama.", 404, true))
    }).await
}

fn page_params(page: i64, feed: &Value) -> Value {
    let total = feed["paging"]["total"].as_i64();
    let newest = feed["items"][0]["id"].as_str();
    if total.is_none() && newest.is_none() {
        return json!({"page":page});
    }
    let fingerprint = format!(
        "{}|{}",
        total.map(|total| total.to_string()).unwrap_or_default(),
        newest.unwrap_or_default()
    );
    let hash = format!("{:x}", Sha1::digest(fingerprint));
    json!({"page":page, "feed": &hash[..16]})
}

fn date(value: &Value) -> Option<NaiveDate> {
    value.as_str()?.parse().ok()
}

fn prepare_item(item: &mut Value, today: NaiveDate) {
    if let Some(deadlines) = item["deadlines"].as_array_mut() {
        for deadline in deadlines.iter_mut().filter(|value| value.is_object()) {
            deadline["is_future"] =
                json!(date(&deadline["date"]).is_some_and(|date| date >= today));
        }
    }
    strip_write_links(item);
    if let Some(links) = item["links"].as_array_mut() {
        links.retain(|link| link["url"].is_string());
    }
}

fn find(items: &[Value], ids: &[String]) -> Option<Value> {
    ids.iter()
        .find_map(|id| {
            items
                .iter()
                .find(|item| item["id"] == *id || item["legacy_id"] == *id)
        })
        .cloned()
}

fn distinct(items: &[Value], earlier: &[Value]) -> Vec<Value> {
    use std::collections::HashMap;
    fn claim(claims: &mut HashMap<String, HashMap<String, String>>, item: &Value) {
        if let Some(id) = item["id"].as_str() {
            let wording = item["legacy_id"].as_str().unwrap_or(id);
            for key in [Some(id.to_owned()), stable_id_of(item)]
                .into_iter()
                .flatten()
            {
                claims
                    .entry(key)
                    .or_default()
                    .entry(wording.to_owned())
                    .or_insert_with(|| id.to_owned());
            }
        }
    }
    let mut claims = HashMap::new();
    for item in earlier {
        claim(&mut claims, item);
    }
    items
        .iter()
        .cloned()
        .map(|mut item| {
            if let (Some(id), Some(legacy)) = (item["id"].as_str(), item["legacy_id"].as_str()) {
                let stable = stable_id_of(&item);
                let matching: Vec<_> = [Some(id), stable.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|key| claims.get(key))
                    .collect();
                if let Some(same) = matching.iter().find_map(|claims| claims.get(legacy)) {
                    item["id"] = json!(same);
                } else if !matching.is_empty() {
                    item["id"] = json!(legacy);
                }
                claim(&mut claims, &item);
            }
            item
        })
        .collect()
}

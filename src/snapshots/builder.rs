use std::{
    collections::{HashMap, HashSet},
    future::Future,
    time::Duration,
};

use laravel::cache;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
    config::portal::PortalConfig,
    extractors::{
        self, advising, announcement, classes, dashboard, financial_history, khs, krs, krs_detail,
        library, portal_context, profile, sipandai_classes, skkm, skripsi, student_course,
        thesis_repository,
    },
    portal::{
        PortalClient, PortalConnection, PortalError, PortalFetchPolicy, PortalSessionManager,
    },
};

use super::{DatasetKey, Result, SnapshotError, entries, scalar};

pub trait DatasetBuilder: Send + Sync {
    fn build(
        &self,
        token: &str,
        owner: &str,
        key: &DatasetKey,
        previous: Option<&Value>,
        force_fresh: bool,
    ) -> impl Future<Output = Result<Value>> + Send;
}

#[derive(Clone)]
pub struct PortalDatasetBuilder {
    config: PortalConfig,
    client: PortalClient,
    sessions: PortalSessionManager,
}

pub(crate) enum AssignmentTargetLookup {
    Resolved(crate::actions::AssignmentTarget),
    Unresolved,
    WrongCourse,
}

impl PortalDatasetBuilder {
    pub fn new(config: PortalConfig, client: PortalClient, sessions: PortalSessionManager) -> Self {
        Self {
            config,
            client,
            sessions,
        }
    }

    pub(crate) async fn resolve_assignment_target(
        &self,
        token: &str,
        owner: &str,
        course_id: u64,
        meeting_id: u64,
    ) -> Result<AssignmentTargetLookup> {
        let key = DatasetKey::new(
            "meeting_detail",
            serde_json::Map::from_iter([
                ("courses_id".into(), json!(course_id.to_string())),
                ("meeting_id".into(), json!(meeting_id.to_string())),
            ]),
        );
        let detail = self.build(token, owner, &key, None, true).await?;
        let assignment = &detail["assignment_info"];
        let href = assignment["upload_link"].as_str().unwrap_or_default();
        let link_id = |name| query_value(href, name).and_then(|value| positive_id(&value));
        let meeting_number = scalar(&assignment["meeting_number"])
            .and_then(|value| positive_id(&value))
            .or_else(|| {
                ["assignment_topic", "main_topic"].iter().find_map(|key| {
                    detail["materials"][key]
                        .as_str()?
                        .split(|ch: char| !ch.is_ascii_digit())
                        .find(|part| !part.is_empty())
                        .and_then(positive_id)
                })
            });
        let (discussion_id, meeting_number) =
            match (link_id("courses_id"), link_id("id"), link_id("pertemuan")) {
                (Some(course), Some(discussion), Some(number)) if course == course_id => {
                    (discussion, number)
                }
                (Some(course), _, _) if course != course_id => {
                    return Ok(AssignmentTargetLookup::WrongCourse);
                }
                _ => match meeting_number {
                    Some(number) => (meeting_id, number),
                    None => return Ok(AssignmentTargetLookup::Unresolved),
                },
            };
        Ok(AssignmentTargetLookup::Resolved(
            crate::actions::AssignmentTarget {
                course_id,
                discussion_id,
                meeting_number,
            },
        ))
    }

    pub(crate) async fn resolve_attendance_target(
        &self,
        token: &str,
        owner: &str,
        class_id: u64,
        dosen_id: u64,
        course_id: u64,
    ) -> Result<Option<crate::actions::AttendanceTarget>> {
        let key = DatasetKey::new(
            "class_detail",
            serde_json::Map::from_iter([
                ("id".into(), json!(class_id.to_string())),
                ("dosen_id".into(), json!(dosen_id.to_string())),
                ("course_id".into(), json!(course_id.to_string())),
            ]),
        );
        let detail = self.build(token, owner, &key, None, true).await?;
        let materials = entries(&detail["course_materials"]);
        let today = jiff::ZonedDateTime::new(
            laravel::now().timestamp(),
            jiff::tz::TimeZone::fixed(jiff::tz::Offset::constant(7)),
        );
        let Some((index, true)) = select_attendance_material(materials, &today.date().to_string())
        else {
            return Ok(None);
        };
        let material = &materials[index];
        let Some(module_id) = material["join_link"]["href"]
            .as_str()
            .and_then(|href| query_value(href, "id"))
            .and_then(|value| positive_id(&value))
        else {
            return Ok(None);
        };
        Ok(Some(crate::actions::AttendanceTarget {
            course_id,
            module_id,
            meeting_number: Some(material_number(material, index)),
        }))
    }
}

fn positive_id(value: &str) -> Option<u64> {
    value.parse().ok().filter(|id| *id > 0)
}

pub fn is_crawl(key: &DatasetKey) -> bool {
    key.dataset == "assignments"
        || (key.dataset == "dashboard"
            && key.params.get("section").and_then(Value::as_str) == Some("attendance"))
}

impl DatasetBuilder for PortalDatasetBuilder {
    async fn build(
        &self,
        token: &str,
        owner: &str,
        key: &DatasetKey,
        previous: Option<&Value>,
        force_fresh: bool,
    ) -> Result<Value> {
        let connection = self
            .sessions
            .connection(token)
            .await?
            .ok_or(PortalError::SessionExpired)?;
        let mut policy = PortalFetchPolicy::new(&self.config).with_fresh(force_fresh);
        if is_crawl(key) {
            policy = policy
                .with_request_delay(Duration::from_millis(self.config.sync.bulk_request_delay));
        }
        let mut pages = Pages {
            builder: self,
            connection,
            owner,
            policy,
            cached: false,
            fetched: false,
        };
        let config = &self.config;
        let mut data = match key.dataset.as_str() {
            "profile" => profile::extract(&pages.page("profile").await?, config)?,
            "lms_classes" => pages.lms().await?,
            "schedule" => pages.schedule().await?,
            "classes" => merge_classes(&pages.lms().await?, &pages.schedule().await?),
            "payments" => financial_history::extract(&pages.page("student_finance").await?)?,
            "portal_context" => portal_context::extract(&pages.page("dashboard").await?, config)?,
            "krs" => krs::extract(&pages.page("student_credit").await?)?,
            "advising" => advising::extract(&pages.page("student_advising").await?, config)?,
            "krs_detail" => {
                let id = required(key, "id")?;
                let numeric = id
                    .parse::<i64>()
                    .ok()
                    .filter(|_| id.bytes().all(|byte| byte.is_ascii_digit()))
                    .ok_or(SnapshotError::InvalidParameter("id"))?;
                let (_, html) = pages
                    .parameterized("student_krs_detail", &[("id", id)])
                    .await?;
                krs_detail::extract(&html, numeric)?
            }
            "grades" => pages.grades().await?,
            "skkm" => skkm::extract(&pages.page("student_skkm").await?, config)?,
            "thesis" => {
                let simasita = pages.page("student_simasita").await?;
                let status = pages.page("student_skripsi").await.ok();
                skripsi::extract(&simasita, status.as_deref(), config)?
            }
            "library" => library::extract(&pages.page("student_ebook").await?, config)?,
            "announcement_page" => {
                let page = key
                    .params
                    .get("page")
                    .and_then(scalar)
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or(1)
                    .max(1);
                pages.announcement(page).await?
            }
            "announcements" => pages.announcements().await?,
            "thesis_repository" => pages.thesis_repository(previous).await?,
            "class_detail" => pages.class_detail(key).await?,
            "meeting_detail" => pages.meeting_detail(key).await?,
            "dashboard" if !is_crawl(key) => {
                let html = pages.page("dashboard").await?;
                let profile = profile::extract(&pages.page("profile").await?, config)?;
                let lms = pages.lms().await?;
                let schedule = pages.schedule().await?;
                let now = chrono::Utc::now().naive_utc() + chrono::TimeDelta::hours(7);
                let mut data = dashboard::extract(
                    &html,
                    dashboard::DashboardInputs {
                        profile: &profile,
                        sipandai_classes: &lms,
                        student_course: &schedule,
                        credit_page: None,
                        credit_from_cache: false,
                        requested_fresh: force_fresh,
                        reference: now,
                    },
                )?;
                if data["dashboard_overview"]["total_credits"] == "0"
                    && let Ok(credit) = pages.page("student_credit").await
                    && let Some(total) = dashboard::parse_credit_page_total(&credit)
                {
                    data["dashboard_overview"]["total_credits"] = json!(total.to_string());
                }
                data
            }
            "dashboard" | "assignments" => pages.crawl(key).await?,
            "exams" => pages.exams().await?,
            _ => return Err(SnapshotError::UnknownDataset(key.dataset.clone())),
        };
        if data.is_object() {
            data["_sync"]["data_origin"] = json!(if pages.cached {
                "server_cache"
            } else {
                "upstream"
            });
        }
        Ok(data)
    }
}

struct Pages<'a> {
    builder: &'a PortalDatasetBuilder,
    connection: PortalConnection,
    owner: &'a str,
    policy: PortalFetchPolicy,
    cached: bool,
    fetched: bool,
}

impl Pages<'_> {
    async fn raw(&mut self, endpoint: &str, url: Url) -> Result<String> {
        let config = &self.builder.config;
        let resource = match endpoint {
            "sipandai_dashboard" => "sipandai_classes",
            "student_finance" => "payments",
            "student_credit" => "krs",
            "dashboard" => "portal_context",
            "course_materials" => "class_detail",
            "discussion" => "meeting_detail",
            "student_announcement" => "announcements",
            "student_advising" => "advising",
            "student_krs_detail" => "krs_detail",
            "sipandai_score" => "khs",
            "student_skkm" => "skkm",
            "student_simasita" | "student_skripsi" => "thesis",
            "student_ebook" => "library_links",
            "student_repository" => "thesis_repository",
            name => name,
        };
        let ttl = config
            .cache
            .resources
            .get(resource)
            .copied()
            .unwrap_or(config.cache.default_ttl);
        let identity = format!("{}|{url}", self.owner);
        let cache_key = format!("rust_portal_page_{}", hex::encode(Sha256::digest(identity)));
        if !self.policy.forces_fresh()
            && ttl > 0
            && let Some(html) = cache::get(&cache_key).await?
        {
            self.cached = true;
            return Ok(html);
        }
        if self.fetched && !self.policy.request_delay().is_zero() {
            tokio::time::sleep(self.policy.request_delay()).await;
        }
        self.fetched = true;
        let response = self.connection.get(url).await?;
        if !response.status().is_success() {
            return Err(PortalError::InvalidResponse.into());
        }
        let html = response.text().await.map_err(|_| PortalError::Connection)?;
        extractors::ensure_not_login(&html).map_err(|_| PortalError::SessionExpired)?;
        if ttl > 0 {
            cache::put(&cache_key, &html, Duration::from_secs(ttl)).await?;
        }
        Ok(html)
    }

    async fn page(&mut self, endpoint: &str) -> Result<String> {
        let (method, url) = self.builder.client.endpoint(endpoint)?;
        if method != reqwest::Method::GET {
            return Err(PortalError::InvalidConfiguration.into());
        }
        self.raw(endpoint, url).await
    }

    async fn parameterized(
        &mut self,
        endpoint: &str,
        params: &[(&str, String)],
    ) -> Result<(Url, String)> {
        let spec = self
            .builder
            .config
            .endpoints
            .get(endpoint)
            .ok_or(PortalError::InvalidConfiguration)?;
        if spec.method != "GET" {
            return Err(PortalError::InvalidConfiguration.into());
        }
        let mut url = Url::parse(&spec.url).map_err(|_| PortalError::InvalidConfiguration)?;
        let mut query = spec.default_query.clone();
        query.extend(
            params
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.clone())),
        );
        url.set_query(None);
        url.query_pairs_mut().extend_pairs(query);
        if spec.required_params.iter().any(|name| {
            !url.query_pairs()
                .any(|(key, value)| key == *name && !value.is_empty())
        }) {
            return Err(PortalError::InvalidConfiguration.into());
        }
        let html = self.raw(endpoint, url.clone()).await?;
        Ok((url, html))
    }

    async fn lms(&mut self) -> Result<Value> {
        Ok(sipandai_classes::extract(
            &self.page("sipandai_dashboard").await?,
        )?)
    }

    async fn schedule(&mut self) -> Result<Value> {
        Ok(student_course::extract(
            &self.page("student_course").await?,
        )?)
    }

    async fn grades(&mut self) -> Result<Value> {
        let config = &self.builder.config;
        let score = match self.page("sipandai_score").await {
            Ok(html) => Ok(khs::extract(&html, config)?),
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(error),
            Err(error) => Err(error),
        };
        let advising = match self.page("student_advising").await {
            Ok(html) => advising::extract(&html, config)?,
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(error),
            Err(_) => Value::Null,
        };
        let id = std::iter::once(&advising["latest_krs_id"])
            .chain(
                entries(&advising["krs_history"])
                    .iter()
                    .map(|entry| &entry["krs_id"]),
            )
            .filter_map(scalar)
            .find(|id| id.parse::<u64>().is_ok_and(|id| id > 0));
        let detail = if let Some(id) = id.as_ref() {
            match self
                .parameterized("student_krs_detail", &[("id", id.clone())])
                .await
            {
                Ok((_, html)) => Some(khs::extract_krs_grades(&html, id, config)?),
                Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                    return Err(error);
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let score_status = match &score {
            Ok(score) if score["found"] == true => "ok",
            Ok(_) => "empty",
            Err(_) => "failed",
        };
        let detail_status = match &detail {
            Some(detail) if detail["found"] == true => "ok",
            Some(_) => "empty",
            None if id.is_none() => "skipped",
            None => "failed",
        };
        let (primary, source) = if score_status == "ok" {
            (score.as_ref().ok(), khs::SOURCE_SCORE)
        } else if detail_status == "ok" {
            (detail.as_ref(), khs::SOURCE_KRS_DETAIL)
        } else if score_status == "empty" && detail_status != "failed" {
            (score.as_ref().ok(), khs::SOURCE_SCORE)
        } else {
            return Err(score
                .err()
                .unwrap_or_else(|| PortalError::InvalidResponse.into()));
        };
        let semesters = primary
            .map(|value| entries(&value["semesters"]))
            .unwrap_or_default();
        let official = detail
            .iter()
            .chain(score.iter())
            .find_map(|page| page.get("cumulative").filter(|summary| !summary.is_null()));
        let courses: Vec<_> = semesters
            .iter()
            .flat_map(|semester| entries(&semester["courses"]))
            .filter(|course| course["is_graded"] == true)
            .collect();
        let conversion = self.conversion(&advising, &courses).await?;
        let conversion_sks = conversion["sks"].as_i64().unwrap_or_default();
        let sks = courses
            .iter()
            .filter_map(|course| course["sks"].as_i64())
            .sum::<i64>();
        let quality = courses
            .iter()
            .filter_map(|course| course["quality_points"].as_f64())
            .sum::<f64>();
        let ipk = (sks > 0).then(|| (quality / sks as f64 * 100.0).round() / 100.0);
        let official_ipk = official.and_then(|summary| summary["ipk"].as_f64());
        let passed = courses
            .iter()
            .filter(|course| course["weight"].as_f64().is_some_and(|weight| weight > 0.0))
            .filter_map(|course| course["sks"].as_i64())
            .sum::<i64>();
        let target = official
            .and_then(|summary| summary["target_sks"].as_i64())
            .unwrap_or(i64::from(config.academic.target_sks));
        let (earned, remaining) = credit_progress(official, passed, conversion_sks, target);
        Ok(json!({
            "found": !semesters.is_empty(), "semesters": semesters, "transcript": courses,
            "transcript_print_url": score.as_ref().ok().and_then(|score| score.get("transcript_print_url")),
            "conversion": conversion,
            "summary": {"official": official, "computed": {"ipk": ipk, "sks_total": sks, "sks_passed": passed, "quality_points_total": quality},
                "ipk": official_ipk.or(ipk), "sks_passed": earned, "conversion_sks": conversion_sks, "quality_points_total": official.and_then(|summary| summary["quality_points_total"].as_f64()).unwrap_or(quality),
                "source": if official_ipk.is_some() { "official" } else { "computed" },
                "progress": {"target_sks": target, "remaining_sks": remaining}},
            "sources": {"khs": source, "is_partial": source != khs::SOURCE_SCORE, "score_page": score_status,
                "krs_detail": detail_status, "krs_id": id},
            "extracted_at": laravel::now().timestamp(),
        }))
    }

    async fn conversion(&mut self, advising: &Value, graded: &[&Value]) -> Result<Value> {
        let ids = conversion_ids(advising);
        let mut status = if advising.is_null() {
            "skipped"
        } else if ids.is_empty() {
            "none"
        } else {
            "ok"
        };
        let mut courses = Vec::new();
        for id in &ids {
            let detail = match self
                .parameterized("student_krs_detail", &[("id", id.to_string())])
                .await
            {
                Ok((_, html)) => krs_detail::extract(&html, *id).map_err(SnapshotError::from),
                Err(error) => Err(error),
            };
            match detail {
                Ok(detail) => courses.extend_from_slice(entries(&detail["courses"])),
                Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                    return Err(error);
                }
                Err(_) => {
                    status = "failed";
                    courses.clear();
                    break;
                }
            }
        }
        let mut conversion = conversion_credits(&courses, graded);
        conversion["status"] = json!(status);
        conversion["krs_ids"] = json!(ids);
        Ok(conversion)
    }

    async fn class_detail(&mut self, key: &DatasetKey) -> Result<Value> {
        let (url, html) = self
            .parameterized(
                "course_materials",
                &[
                    ("id", required(key, "id")?),
                    ("dosen_id", required(key, "dosen_id")?),
                    ("course_id", required(key, "course_id")?),
                ],
            )
            .await?;
        Ok(classes::extract_class_detail(&html, url.as_str()))
    }

    async fn meeting_detail(&mut self, key: &DatasetKey) -> Result<Value> {
        let (url, html) = self
            .parameterized(
                "discussion",
                &[
                    ("id", required(key, "meeting_id")?),
                    ("courses_id", required(key, "courses_id")?),
                ],
            )
            .await?;
        let mut meeting = classes::extract_meeting_detail(&html, url.as_str());
        let assignment = &meeting["assignment_info"];
        let materials = &meeting["materials"];
        if ![
            &assignment["upload_link"],
            &assignment["upload_text"],
            &materials["assignment_topic"],
            &materials["assignment_instructions"],
            &materials["assignment_material_iframe"],
        ]
        .iter()
        .any(|field| field.as_str().is_some_and(|text| !text.trim().is_empty()))
        {
            return Ok(meeting);
        }
        let upload_link = assignment["upload_link"].as_str().unwrap_or_default();
        let number = query_value(upload_link, "pertemuan")
            .and_then(|number| number.parse::<u64>().ok())
            .or_else(|| {
                [
                    &materials["assignment_topic"],
                    &materials["main_topic"],
                    &meeting["conformity_info"]["description"],
                    &meeting["meeting_info"]["breadcrumb"],
                    &meeting["meeting_info"]["title"],
                ]
                .iter()
                .filter_map(|value| value.as_str())
                .find_map(meeting_number)
            });
        let has_upload = !upload_link.trim().is_empty();
        let course = required(key, "courses_id")?;
        let mut class = meeting["meeting_info"]["class_ref"]
            .as_object()
            .filter(|class| {
                class.get("course_id").and_then(scalar).as_deref() == Some(course.as_str())
            })
            .cloned();
        meeting["assignment_info"]["status"] = json!("unresolved");
        let Some(number) = number else {
            return Ok(meeting);
        };
        meeting["assignment_info"]["meeting_number"] = json!(number.to_string());
        if class.is_none() {
            match self.lms().await {
                Ok(lms) => {
                    class = entries(&lms["classes"])
                        .iter()
                        .filter_map(|class| class["join_link"]["params"].as_object())
                        .find(|params| {
                            params.get("course_id").and_then(scalar).as_deref()
                                == Some(course.as_str())
                        })
                        .cloned()
                }
                Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                    return Err(error);
                }
                Err(_) => return Ok(meeting),
            }
        }
        let Some(class) = class else {
            return Ok(meeting);
        };
        let class = DatasetKey::new("class_detail", class);
        let detail = match self.class_detail(&class).await {
            Ok(detail) => detail,
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(error),
            Err(_) => return Ok(meeting),
        };
        meeting["class_url"] = json!(format!(
            "/class/{}?dosen_id={}&course_id={}",
            required(&class, "id")?,
            required(&class, "dosen_id")?,
            required(&class, "course_id")?
        ));
        let submission = entries(&detail["assignment_history"]["assignments"])
            .iter()
            .find(|submission| {
                scalar(&submission["meeting"]).and_then(|num| num.parse::<u64>().ok())
                    == Some(number)
            });
        let assignment = &mut meeting["assignment_info"];
        if let Some(submission) = submission {
            assignment["status"] = json!("uploaded");
            assignment["submission"] = submission.clone();
        } else {
            assignment["status"] = json!(if has_upload {
                "not_uploaded"
            } else {
                "upload_unavailable"
            });
        }
        Ok(meeting)
    }

    async fn announcement(&mut self, page: i64) -> Result<Value> {
        let config = &self.builder.config;
        let url = announcement::announcement_page_url(&config.base_url, page as u64);
        let url = Url::parse(&url).map_err(|_| PortalError::InvalidConfiguration)?;
        Ok(announcement::extract(
            &self.raw("student_announcement", url).await?,
            page,
            config,
        )?)
    }

    async fn announcements(&mut self) -> Result<Value> {
        let first = self.announcement(1).await?;
        let last = first["paging"]["last_page"].as_i64();
        let mut items = entries(&first["items"]).to_vec();
        let mut pages_loaded = 1;
        let mut complete = true;
        for page in 2..=last.unwrap_or(1).min(3) {
            match self.announcement(page).await {
                Ok(parsed) => {
                    items.extend_from_slice(entries(&parsed["items"]));
                    pages_loaded = page;
                }
                Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                    return Err(error);
                }
                Err(_) => {
                    complete = false;
                    break;
                }
            }
        }
        announcement::with_stable_ids(&mut items);
        let mut seen = HashSet::new();
        items.retain(|item| announcement::stable_id_of(item).is_none_or(|id| seen.insert(id)));
        items.sort_by(|left, right| {
            right["published_date"]
                .as_str()
                .cmp(&left["published_date"].as_str())
        });
        let upcoming = upcoming_deadlines(&items);
        let has_more = last.is_some_and(|last| pages_loaded < last);
        Ok(json!({
            "items": items, "notice": first["notice"], "upcoming_deadlines": upcoming,
            "generated_at": laravel::now().timestamp(),
            "paging": { "pages_loaded": pages_loaded, "last_page": last, "total": first["paging"]["total"],
                "has_more": has_more, "next_page": has_more.then_some(pages_loaded + 1), "complete": complete,
                "stopped_at_known": false },
        }))
    }

    async fn thesis_repository(&mut self, previous: Option<&Value>) -> Result<Value> {
        let base = &self.builder.config.base_url;
        let mut pages = HashMap::new();
        let first = self.page("student_repository").await?;
        let initial = thesis_repository::extract_index(&first, previous, base, |_| None)?;
        if initial["complete"] == true {
            return Ok(initial);
        }
        let parsed = thesis_repository::extract(&first, 1, base)?;
        let last = parsed["paging"]["last_page"]
            .as_u64()
            .unwrap_or(thesis_repository::MAX_PAGES)
            .min(thesis_repository::MAX_PAGES);
        for page in 2..=last {
            let html = match self
                .parameterized("student_repository", &[("page", page.to_string())])
                .await
            {
                Ok((_, html)) => html,
                Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => {
                    return Err(error);
                }
                Err(_) => break,
            };
            let empty =
                entries(&thesis_repository::extract(&html, page, base)?["records"]).is_empty();
            pages.insert(page, html);
            if empty {
                break;
            }
        }
        Ok(thesis_repository::extract_index(
            &first,
            previous,
            base,
            |page| pages.get(&page).map(String::as_str),
        )?)
    }

    async fn crawl(&mut self, key: &DatasetKey) -> Result<Value> {
        let today = jiff::ZonedDateTime::new(
            laravel::now().timestamp(),
            jiff::tz::TimeZone::fixed(jiff::tz::Offset::constant(7)),
        );
        let day = [
            "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu",
        ][today.weekday().to_monday_zero_offset() as usize];
        let lms = self.lms().await?;
        let mut result = Vec::new();
        for class in entries(&lms["classes"]) {
            let attendance = key.dataset == "dashboard";
            if attendance
                && !class["schedule"]["day"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(day))
            {
                continue;
            }
            let Some(params) = class["join_link"]["params"].as_object() else {
                continue;
            };
            let detail = self
                .class_detail(&DatasetKey::new("class_detail", params.clone()))
                .await?;
            let materials = entries(&detail["course_materials"]);
            let attendance_material = attendance
                .then(|| select_attendance_material(materials, &today.date().to_string()))
                .flatten();
            let selected = if attendance {
                attendance_material
                    .as_ref()
                    .map_or(&[][..], |(index, _)| &materials[*index..=*index])
            } else {
                materials
            };
            for material in selected {
                let Some(key) = meeting_key(material) else {
                    continue;
                };
                let reliable = attendance_material.is_some_and(|(_, is_today)| is_today);
                let meeting = if !attendance || reliable {
                    self.meeting_detail(&key).await?
                } else {
                    Value::Null
                };
                let id = &key.params["meeting_id"];
                let course_id = &key.params["courses_id"];
                let link = format!(
                    "/meeting/{}?courses_id={}",
                    id.as_str().unwrap_or_default(),
                    course_id.as_str().unwrap_or_default()
                );
                if attendance {
                    let index = attendance_material.expect("selected attendance material").0;
                    let number = material_number(material, index);
                    let (today_material, attendance_target_reliable) =
                        attendance_reference(material, number, reliable);
                    let Some(target) = reliable
                        .then_some(number)
                        .or_else(|| fallback_attendance_number(&detail))
                    else {
                        continue;
                    };
                    result.push(json!({
                        "meeting_id": id, "meeting_number": target, "courses_id": course_id,
                        "meeting_url": link, "course_code": class["course_info"]["code"], "course_name": class["course_info"]["name"],
                        "attendance_info": meeting["attendance_info"], "schedule": class["schedule"],
                        "today_material": today_material, "attendance_target_reliable": attendance_target_reliable,
                    }));
                } else {
                    let assignment = &meeting["assignment_info"];
                    if assignment["status"] == "uploaded" || assignment["status"] == "unresolved" {
                        continue;
                    }
                    let materials = &meeting["materials"];
                    let can_submit = assignment["upload_link"]
                        .as_str()
                        .is_some_and(|href| !href.is_empty());
                    if !can_submit
                        && ![
                            "assignment_topic",
                            "assignment_instructions",
                            "assignment_material_iframe",
                        ]
                        .iter()
                        .any(|field| {
                            materials[field]
                                .as_str()
                                .is_some_and(|value| !value.is_empty())
                        })
                    {
                        continue;
                    }
                    let deadline = assignment["deadline"]
                        .as_str()
                        .filter(|value| !matches!(*value, ":" | ""))
                        .or_else(|| materials["assignment_instructions"].as_str())
                        .filter(|value| !value.is_empty());
                    result.push(json!({
                        "meeting_id": id, "meeting_number": material["meeting_number"], "meeting_url": link,
                        "course_code": class["course_info"]["code"], "course_name": class["course_info"]["name"],
                        "lecturer_name": class["lecturer_info"]["name"], "material_title": materials["assignment_topic"],
                        "material_date": material["date"], "deadline": deadline, "deadline_date": deadline.and_then(iso_date),
                        "assignment_file_url": materials["assignment_material_iframe"], "can_submit_directly": can_submit,
                        "upload_status_text": if can_submit { Value::Null } else { assignment["status_text"].clone() },
                    }));
                }
            }
        }
        if key.dataset == "dashboard" {
            return Ok(
                json!({"date": today.date().to_string(), "day": day, "current_time": today.strftime("%H:%M").to_string(), "classes": result}),
            );
        }
        result.sort_by(|left, right| {
            left["deadline_date"]
                .as_str()
                .unwrap_or("9999")
                .cmp(right["deadline_date"].as_str().unwrap_or("9999"))
        });
        result.truncate(20);
        Ok(json!({"assignments": result}))
    }

    async fn exams(&mut self) -> Result<Value> {
        let (mut exams, failure) = match self.page("exam_list").await {
            Ok(html) => (parse_exams(&html), None),
            Err(error @ SnapshotError::Portal(PortalError::SessionExpired)) => return Err(error),
            Err(error) => (Vec::new(), Some(error)),
        };
        if (exams.is_empty()
            || exams
                .iter()
                .any(|exam| exam["id"].as_i64().unwrap_or_default() == 0))
            && let Ok(classes) = self.lms().await
        {
            exams = apply_exam_fallback(exams, entries(&classes["classes"]));
        }
        let source = if let Some(failure) = failure {
            if exams.is_empty() {
                return Err(failure);
            }
            "class_schedule_fallback"
        } else {
            "exam_page"
        };
        Ok(json!({"exams": exams, "source": source, "generated_at": laravel::now().timestamp()}))
    }
}

fn material_number(material: &Value, index: usize) -> u64 {
    scalar(&material["meeting_number"])
        .and_then(|number| number.parse().ok())
        .unwrap_or(index as u64 + 1)
}

fn fallback_attendance_number(detail: &Value) -> Option<u64> {
    let summary = &detail["attendance_info"]["summary"];
    let held = summary["held_meetings"]
        .as_u64()
        .or_else(|| summary["total_meetings"].as_u64())?;
    (held > 0).then_some(held + 1)
}

pub(super) fn select_attendance_material(
    materials: &[Value],
    today: &str,
) -> Option<(usize, bool)> {
    let date = |material: &Value| iso_date(material["date"].as_str().unwrap_or_default());
    materials
        .iter()
        .position(|material| date(material).as_deref() == Some(today))
        .map(|index| (index, true))
        .or_else(|| {
            materials
                .iter()
                .enumerate()
                .max_by_key(|(index, material)| {
                    (date(material), material_number(material, *index), *index)
                })
                .map(|(index, _)| (index, false))
        })
}

pub(super) fn attendance_reference(material: &Value, number: u64, is_today: bool) -> (Value, bool) {
    (
        json!({"title": material["title"], "date": material["date"], "time": material["time"],
        "meeting_number": number, "is_today": is_today}),
        is_today,
    )
}

pub(super) fn apply_exam_fallback(mut exams: Vec<Value>, classes: &[Value]) -> Vec<Value> {
    let class_exams: Vec<_> = classes.iter().filter_map(|class| {
        let params = &class["join_link"]["params"];
        let id = ["course_id", "id"].iter().find_map(|key| scalar(&params[key])?.parse::<i64>().ok())?;
        let name = class["course_info"]["name"].as_str().filter(|name| !name.is_empty())?;
        let schedule = &class["schedule"];
        let day = schedule["day"].as_str().unwrap_or_default().trim();
        let time = ["formatted_time", "time_range", "time"].iter().find_map(|key| schedule[key].as_str()).unwrap_or_default().trim();
        Some(json!({"id": id, "course_code": class["course_info"]["code"].as_str().unwrap_or_default(),
            "course_name": name, "schedule": format!("{day} {time}").trim(), "status": "Terjadwal",
            "upload_url": null, "can_upload": false, "source": "class_schedule",
            "class_reference": {"id": params["id"], "course_id": id, "dosen_id": params["dosen_id"]}}))
    }).collect();
    if exams.is_empty() {
        return class_exams;
    }
    let pattern = regex::Regex::new(r"\b([A-Z]{1,4}\d{4,})\s*(.*)$").expect("static pattern");
    let keys = |exam: &Value| {
        let code = exam["course_code"].as_str().unwrap_or_default();
        let name = exam["course_name"].as_str().unwrap_or_default();
        let parsed = [code, name]
            .iter()
            .find_map(|value| pattern.captures(value));
        let name_parts = pattern.captures(name);
        let normalize_code = |code: &str| {
            code.chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase()
        };
        let code = normalize_code(
            parsed
                .as_ref()
                .map_or(code, |parts| parts.get(1).unwrap().as_str()),
        );
        let name_text = parsed
            .as_ref()
            .and_then(|parts| parts.get(2))
            .filter(|part| !part.as_str().trim().is_empty())
            .or_else(|| {
                name_parts
                    .as_ref()
                    .and_then(|parts| parts.get(2))
                    .filter(|part| !part.as_str().trim().is_empty())
            })
            .map_or(name, |part| part.as_str());
        let name_key = name_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let mut keys = Vec::new();
        if !code.is_empty() {
            keys.push(format!("code:{code}"));
        }
        if !name_key.is_empty() {
            keys.push(format!("name:{name_key}"));
        }
        if let Some(parts) = name_parts {
            keys.push(format!(
                "code:{}",
                normalize_code(parts.get(1).unwrap().as_str())
            ));
        }
        keys
    };
    let mut by_key = std::collections::HashMap::new();
    for class in &class_exams {
        for key in keys(class) {
            by_key
                .entry(key)
                .and_modify(|candidate: &mut Option<&Value>| {
                    if candidate.is_some_and(|previous| previous["id"] != class["id"]) {
                        *candidate = None;
                    }
                })
                .or_insert(Some(class));
        }
    }
    for exam in &mut exams {
        if exam["id"].as_i64().unwrap_or_default() == 0
            && let Some(class) = keys(exam)
                .iter()
                .find_map(|key| by_key.get(key).copied().flatten())
        {
            exam["id"] = class["id"].clone();
            exam["can_upload"] = json!(false);
            if exam["source"].is_null() {
                exam["source"] = json!("exam_list_with_class_id");
            }
            exam["class_reference"] = class["class_reference"].clone();
        }
    }
    exams
}

pub(super) fn conversion_ids(advising: &Value) -> Vec<i64> {
    let mut seen = HashSet::new();
    entries(&advising["krs_history"])
        .iter()
        .filter(|entry| entry["semester"] == "T")
        .filter_map(|entry| scalar(&entry["krs_id"])?.parse().ok())
        .filter(|id| *id > 0 && seen.insert(*id))
        .collect()
}

pub(super) fn conversion_credits(courses: &[Value], graded: &[&Value]) -> Value {
    let identity = |course: &Value| {
        let code = course["code"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_uppercase();
        let name = course["name"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let key = if code.is_empty() {
            format!("name:{}", name.to_lowercase())
        } else {
            format!("code:{code}")
        };
        (code, name, key)
    };
    let graded: HashSet<_> = graded.iter().map(|course| identity(course).2).collect();
    let mut seen = HashSet::new();
    let mut counted = Vec::new();
    let mut excluded = Vec::new();
    let mut total = 0;
    for course in courses {
        let (code, name, key) = identity(course);
        let sks = scalar(&course["sks"])
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or_default();
        if (code.is_empty() && name.is_empty()) || sks <= 0 || !seen.insert(key.clone()) {
            continue;
        }
        if graded.contains(&key) {
            excluded.push(if code.is_empty() { name } else { code });
        } else {
            total += sks;
            counted.push(
                json!({"code": code, "name": (!name.is_empty()).then_some(name), "sks": sks}),
            );
        }
    }
    json!({"courses": counted, "course_count": counted.len(), "sks": total, "already_graded_codes": excluded})
}

pub(super) fn credit_progress(
    official: Option<&Value>,
    passed: i64,
    conversion: i64,
    target: i64,
) -> (i64, i64) {
    let official = official.filter(|summary| summary["ipk"].is_number());
    let earned = official
        .and_then(|summary| summary["sks_total"].as_i64())
        .unwrap_or(passed)
        + conversion;
    let remaining = official
        .and_then(|summary| {
            summary["sks_remaining"]
                .as_i64()
                .map(|remaining| remaining - conversion)
        })
        .unwrap_or_else(|| target - earned);
    (earned, remaining.max(0))
}

pub(crate) fn meeting_key(material: &Value) -> Option<DatasetKey> {
    let href = material["join_link"]["href"].as_str()?;
    let query = href.split_once('?')?.1.split('#').next()?;
    let mut params = serde_json::Map::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "id" => {
                params.insert("meeting_id".into(), json!(value));
            }
            "courses_id" => {
                params.insert("courses_id".into(), json!(value));
            }
            _ => {}
        }
    }
    (params.len() == 2).then(|| DatasetKey::new("meeting_detail", params))
}

fn query_value(href: &str, field: &str) -> Option<String> {
    let href = html_escape::decode_html_entities(href);
    let query = href.split_once('?')?.1.split('#').next()?;
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == field)
        .map(|(_, value)| value.into_owned())
}

fn meeting_number(text: &str) -> Option<u64> {
    let lower = text.to_lowercase();
    let (_, number) = lower.split_once("pertemuan ")?;
    number.split_whitespace().next()?.parse().ok()
}

fn upcoming_deadlines(items: &[Value]) -> Vec<Value> {
    let today = (chrono::Utc::now() + chrono::TimeDelta::hours(7)).date_naive();
    let date = |value: &Value| chrono::NaiveDate::parse_from_str(value.as_str()?, "%Y-%m-%d").ok();
    let mut upcoming: Vec<_> = items.iter().flat_map(|item|
        entries(&item["deadlines"]).iter().filter_map(move |deadline| {
            let end = date(&deadline["date"])?;
            if end < today { return None; }
            let start = date(&deadline["start"]);
            Some(json!({"announcement_id": item["id"], "title": item["title"], "category": item["category"],
                "category_label": item["category_label"], "date": end.to_string(), "start": deadline["start"],
                "type": deadline["type"], "context": deadline["context"], "days_left": (end - today).num_days(),
                "is_ongoing": start.is_some_and(|start| start <= today)}))
        })
    ).collect();
    upcoming.sort_by(|left, right| {
        (left["date"].as_str(), left["start"].as_str())
            .cmp(&(right["date"].as_str(), right["start"].as_str()))
    });
    upcoming
}

fn parse_exams(html: &str) -> Vec<Value> {
    use scraper::{Html, Selector};
    let document = Html::parse_document(html);
    let selector = |pattern: &str| Selector::parse(pattern).expect("static selector");
    let text = |node: scraper::ElementRef<'_>| {
        node.text()
            .flat_map(str::split_whitespace)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut seen = HashSet::new();
    let mut exams = Vec::new();
    for table in document.select(&selector("table")) {
        let headings: Vec<_> = table
            .select(&selector("thead tr th, tr th"))
            .map(|node| text(node).to_lowercase())
            .collect();
        let course = headings.iter().position(|name| {
            ["mata kuliah", "matakuliah", "matkul", "course"]
                .iter()
                .any(|field| name.contains(field))
        });
        for row in table.select(&selector("tr")) {
            let cells: Vec<_> = row.select(&selector("td")).map(text).collect();
            let offset = usize::from(
                cells
                    .first()
                    .is_some_and(|cell| cell.parse::<u64>().is_ok()),
            );
            let link = row
                .select(&selector("a[href]"))
                .filter_map(|link| link.attr("href"))
                .find(|link| link.contains("ujian") || link.contains("exam"));
            if cells.len() < offset + 2 || (course.is_none() && link.is_none()) {
                continue;
            }
            let identify = |pred: fn(&str) -> bool, index| {
                headings
                    .iter()
                    .position(|name| pred(name))
                    .and_then(|pos| cells.get(pos))
                    .or_else(|| cells.get(offset + index))
                    .map_or("", String::as_str)
            };
            let code = identify(|name| name.contains("kode") || name == "kd", 0);
            let name = cells
                .get(course.unwrap_or(offset + 1))
                .map_or("", String::as_str);
            let schedule = identify(|name| name.contains("jadwal") || name == "tanggal", 2);
            let status = identify(|name| name.contains("status") || name == "keterangan", 3);
            let id = link
                .and_then(|href| href.split_once('?'))
                .and_then(|(_, query)| {
                    url::form_urlencoded::parse(query.as_bytes()).find_map(|(key, value)| {
                        (key == "id").then(|| value.parse::<i64>().ok()).flatten()
                    })
                });
            if !name.is_empty()
                && seen.insert(id.map_or_else(
                    || format!("{code}|{name}|{schedule}|{status}"),
                    |id| format!("id:{id}"),
                ))
            {
                exams.push(json!({"id": id, "course_code": code, "course_name": name, "schedule": schedule, "status": status, "upload_url": link, "can_upload": link.is_some()}));
            }
        }
    }
    exams
}

fn required(key: &DatasetKey, name: &'static str) -> Result<String> {
    key.params
        .get(name)
        .and_then(scalar)
        .filter(|value| !value.trim().is_empty())
        .ok_or(SnapshotError::InvalidParameter(name))
}

fn iso_date(text: &str) -> Option<String> {
    let mut words = text.split(|character: char| !character.is_alphanumeric());
    let words: Vec<_> = words.by_ref().filter(|word| !word.is_empty()).collect();
    let months = [
        "januari",
        "februari",
        "maret",
        "april",
        "mei",
        "juni",
        "juli",
        "agustus",
        "september",
        "oktober",
        "november",
        "desember",
    ];
    words.windows(3).find_map(|parts| {
        let number = |offset: usize| parts[offset].parse::<u32>().ok();
        let date = if parts[0].len() == 4 {
            chrono::NaiveDate::from_ymd_opt(parts[0].parse().ok()?, number(1)?, number(2)?)
        } else {
            let month = number(1).or_else(|| {
                months
                    .iter()
                    .position(|month| month.eq_ignore_ascii_case(parts[1]))
                    .map(|month| month as u32 + 1)
            })?;
            chrono::NaiveDate::from_ymd_opt(parts[2].parse().ok()?, month, number(0)?)
        }?;
        Some(date.to_string())
    })
}

fn class_schedule_key(class: &Value) -> (String, String, String) {
    (
        scalar(&class["course_info"]["code"]).unwrap_or_default(),
        scalar(&class["schedule"]["day"]).unwrap_or_default(),
        scalar(&class["schedule"]["time"])
            .or_else(|| scalar(&class["schedule"]["time_range"]))
            .unwrap_or_default(),
    )
}

fn merge_classes(lms: &Value, schedule: &Value) -> Value {
    let schedule_by_key: HashMap<_, _> = entries(&schedule["classes"])
        .iter()
        .map(|row| (class_schedule_key(row), row))
        .collect();
    let classes: Vec<_> = entries(&lms["classes"])
        .iter()
        .cloned()
        .map(|mut class| {
            if let Some(reference) = schedule_by_key.get(&class_schedule_key(&class)) {
                class["class_room_info"] = reference["class_room_info"].clone();
                class["student_course_reference"] = (*reference).clone();
            }
            class
        })
        .collect();
    let prefer = |name: &str| {
        lms.get(name)
            .or_else(|| schedule.get(name))
            .cloned()
            .unwrap_or_else(|| json!([]))
    };
    json!({
        "student_info": prefer("student_info"), "classes": classes, "semester_info": prefer("semester_info"),
        "data_sources": {"sipandai_dashboard": true, "student_course": true},
        "extracted_at": laravel::now(),
    })
}

use super::*;
use crate::{
    http::requests::{
        PortalArchiveClassRequest, PortalArchiveDestroyRequest, PortalArchiveVersionIndexRequest,
    },
    models::{PortalArchiveVersion as Version, PortalArchivedFile, PortalOfflineAccount},
    snapshots::{ArchivedFileCandidate, ArchivedFileStore, DataArchive, compare},
};
use laravel::http::header;
use laravel::time::Timestamp;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

fn iso(time: Option<Timestamp>) -> Option<String> {
    time.map(|time| time.strftime("%Y-%m-%dT%H:%M:%S%.6fZ").to_string())
}

fn label<'a>(config: &'a PortalConfig, dataset: &'a str) -> &'a str {
    config
        .datasets
        .get(dataset)
        .and_then(|entry| entry.archive.as_ref())
        .and_then(|archive| archive["label"].as_str())
        .unwrap_or(dataset)
}

fn version_data(version: &Version) -> Value {
    json!({
        "id":version.id,"dataset":version.dataset,"params":empty_array(version.params.as_ref().unwrap_or(&Value::Null)),
        "subject":version.subject,"status":version.status,"findings":empty_array(version.findings.as_ref().unwrap_or(&Value::Null)),
        "first_seen_at":iso(version.first_seen_at),"last_seen_at":iso(version.last_seen_at),
        "seen_count":version.seen_count,"trusted_at":iso(version.trusted_at),"resolved_at":iso(version.resolved_at),
    })
}

fn current<'a>(versions: impl Iterator<Item = &'a Version>) -> Option<i64> {
    versions
        .filter(|version| version.status == Version::STATUS_TRUSTED && version.trusted_at.is_some())
        .max_by_key(|version| (version.trusted_at, version.id))
        .map(|version| version.id)
}

pub(crate) async fn archive_summary(request: Request) -> Response {
    handle(&request, "Gagal memuat arsip", async |context| {
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        let archive = &context.portal.repository.archive;
        let owner = context.access.owner();
        let mut datasets = Vec::new();
        for dataset in config.datasets.keys().filter(|dataset| archive.archives(dataset)) {
            let versions = archive.versions(owner, dataset, None).await?;
            let groups: std::collections::HashSet<_> =
                versions.iter().map(|version| &version.params_hash).collect();
            datasets.push(json!({
                "dataset":dataset,"label":label(config, dataset),"versions":versions.len(),
                "groups":groups.len(),
                "open_suspects":versions.iter().filter(|version| version.status == Version::STATUS_SUSPECT).count(),
                "last_seen_at":iso(versions.first().and_then(|version| version.last_seen_at)),
            }));
        }
        let files = files_for_owner(owner).await?;
        let account = context.portal.offline.find(owner).await?;
        Ok(success("Archive summary retrieved", json!({"data":{
            "datasets":datasets,"files":file_totals(&files),
            "background_sync":super::sync::status(config, account.as_ref()),
        }}), Value::Null))
    }).await
}

async fn files_for_owner(owner: &str) -> Result<Vec<PortalArchivedFile>, SnapshotError> {
    Ok(PortalArchivedFile::query()
        .filter(PortalArchivedFile::for_owner(owner))
        .oldest(PortalArchivedFile::course_name)
        .oldest(PortalArchivedFile::meeting_number)
        .oldest(PortalArchivedFile::kind)
        .get()
        .await?)
}

fn file_totals(files: &[PortalArchivedFile]) -> Value {
    json!({"count":files.len(), "bytes":files.iter().map(|file| file.size).sum::<i64>()})
}

pub(crate) async fn archive_destroy(mut request: Request) -> laravel::Result<Response> {
    let validation = RequestContext {
        has_campus_session_token: true,
        ..Default::default()
    };
    if let Err(response) =
        validate_body::<PortalArchiveDestroyRequest>(&mut request, &validation).await?
    {
        return Ok(response);
    }
    Ok(handle(&request, "Gagal menghapus arsip", async |context| {
        let access = &context.access;
        let owner = access.owner();
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        let archive = &context.portal.repository.archive;
        let snapshots = &context.portal.repository.snapshots;
        for (dataset, settings) in &config.datasets {
            if !settings.parameterized {
                snapshots
                    .forget(owner, &DatasetKey::unparameterized(dataset))
                    .await?;
            }
            for version in archive.versions(owner, dataset, None).await? {
                snapshots
                    .forget(owner, &key(dataset, version.params.unwrap_or_default()))
                    .await?;
            }
        }
        snapshots
            .forget(owner, &key("dashboard", json!({"section":"attendance"})))
            .await?;
        let versions = archive.delete_owner(owner).await?;
        let files = ArchivedFileStore::new(config.archive.files.clone())
            .delete_owner(owner)
            .await?;
        PortalOfflineAccount::query()
            .filter(PortalOfflineAccount::owner_hash.eq(owner))
            .delete()
            .await?;
        if access.is_offline() {
            context
                .portal
                .offline
                .end_offline_session(&context.token)
                .await?;
        }
        Ok(success(
            "Arsip WeCIC kamu sudah dihapus.",
            json!({"data":{"versions":versions,"files":files}}),
            Value::Null,
        ))
    })
    .await)
}

pub(crate) async fn archive_class(mut request: Request) -> laravel::Result<Response> {
    let validation = RequestContext {
        has_campus_session_token: true,
        ..Default::default()
    };
    let form = match validate_body::<PortalArchiveClassRequest>(&mut request, &validation).await? {
        Ok(form) => form,
        Err(response) => return Ok(response),
    };
    Ok(handle(
        &request,
        "Gagal mengarsipkan materi kelas",
        async |context| {
            let Some(params) = super::reads::class_params(&context, form.id).await? else {
                return Ok(error(
                    "Kelas tidak ditemukan di daftar kelas kamu.",
                    404,
                    true,
                ));
            };
            let class_id = form.id.to_string();
            laravel::task::spawn(async move {
                let _ = archive_materials(&context, params).await;
            });
            Ok(success(
                "Materi kelas sedang diarsipkan. Kamu akan diberi tahu saat selesai.",
                json!({"data":{"status":"queued","class_id":class_id}}),
                Value::Null,
            )
            .with_status(202))
        },
    )
    .await)
}

async fn archive_materials(context: &Context, params: Value) -> Result<(), SnapshotError> {
    let config = laravel::config();
    let config = config.section::<PortalConfig>();
    if !config.archive.enabled || !config.archive.files.enabled {
        return Ok(());
    }
    let portal = &context.portal;
    let connection = portal
        .sessions
        .connection(&context.token)
        .await?
        .ok_or(PortalError::SessionExpired)?;
    let guard = portal.client.guard();
    let store = ArchivedFileStore::new(config.archive.files.clone());
    let owner = context.access.owner();
    let result = context.read("class_detail", params.clone()).await?;
    let detail = result.data.unwrap_or_default();
    let course = &detail["course_info"];
    let course_name = course["name"].as_str();
    let course_id = params["course_id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| params["course_id"].as_i64().map(|id| id.to_string()));
    let Some(reference) = detail["request_url"]
        .as_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
    else {
        return Ok(());
    };
    if let Some(url) = course["rps_link"]
        .as_str()
        .filter(|href| !href.is_empty())
        .and_then(|href| guard.resolve(href, &reference).ok())
        .and_then(|url| guard.assert_campus_file_url(url.as_str()).ok())
    {
        let _ = store
            .download(
                &connection,
                owner,
                &ArchivedFileCandidate {
                    source_url: url.to_string(),
                    kind: "rps",
                    title: None,
                    course_key: course_id.clone(),
                    meeting_id: None,
                    meeting_number: None,
                },
                course_name,
            )
            .await;
    }
    let mut meetings = std::collections::HashSet::new();
    for row in rows(&detail["course_materials"]) {
        let Some(url) = row["join_link"]["href"]
            .as_str()
            .and_then(|href| guard.resolve(href, &reference).ok())
        else {
            continue;
        };
        let pairs: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
        let Some(id) = pairs
            .get("id")
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|id| *id > 0)
        else {
            continue;
        };
        let Some(course_id) = course_id.as_deref() else {
            continue;
        };
        if pairs.get("courses_id").is_some_and(|id| id != course_id) || !meetings.insert(id) {
            continue;
        }
        let params = json!({"meeting_id":id,"courses_id":course_id});
        if let Ok(meeting) = context.read("meeting_detail", params.clone()).await
            && let Some(data) = meeting.data
        {
            for candidate in
                ArchivedFileStore::candidates(guard, &data, &key("meeting_detail", params))
            {
                let _ = store
                    .download(&connection, owner, &candidate, course_name)
                    .await;
            }
        }
    }
    Ok(())
}

pub(crate) async fn archive_files(request: Request) -> Response {
    handle(&request, "Gagal memuat berkas arsip", async |context| {
        let files = files_for_owner(context.access.owner()).await?;
        let mut courses = Vec::<Value>::new();
        for file in &files {
            let course = if let Some(index) = courses
                .iter()
                .position(|group| group["course_key"].as_str() == file.course_key.as_deref())
            {
                &mut courses[index]
            } else {
                courses.push(json!({"course_key":file.course_key,"course_name":null,"files":[]}));
                courses.last_mut().unwrap()
            };
            if course["course_name"].is_null()
                && let Some(name) = file.course_name.as_ref().filter(|name| !name.is_empty())
            {
                course["course_name"] = json!(name);
            }
            let kind_label = match file.kind.as_str() {
                "modul" => "Materi",
                "latihan" => "Latihan / tugas",
                "rps" => "RPS",
                kind => kind,
            };
            course["files"].as_array_mut().unwrap().push(json!({
                "id":file.id,"course_key":file.course_key,"course_name":file.course_name,
                "meeting_id":file.meeting_id,"meeting_number":file.meeting_number,"kind":file.kind,
                "title":file.title,"filename":file.filename,"mime":file.mime,"size":file.size,
                "archived_at":iso(Some(file.archived_at)),
                "download_url":format!("/api/archive/files/{}", file.id),"kind_label":kind_label,
            }));
        }
        Ok(success(
            "Archived files retrieved",
            json!({"data":{
                "courses":courses,"totals":file_totals(&files)
            }}),
            Value::Null,
        ))
    })
    .await
}

pub(crate) async fn archive_file(request: Request) -> Response {
    handle(&request, "Gagal memuat berkas arsip", async |context| {
        let missing = || error("Berkas arsip tidak ditemukan.", 404, true);
        let Some(id) = request.route("file").and_then(|id| id.parse().ok()) else {
            return Ok(missing());
        };
        let config = laravel::config();
        let store = ArchivedFileStore::new(config.section::<PortalConfig>().archive.files.clone());
        let owner = context.access.owner();
        let Some(file) = store.find(owner, id).await? else {
            return Ok(missing());
        };
        let Some(bytes) = store.contents(owner, id).await? else {
            return Ok(missing());
        };
        let mime = file
            .mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let safe = matches!(
            mime.as_str(),
            "application/pdf"
                | "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "text/plain"
        );
        let download = request.uri().query().is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes()).any(|(key, value)| {
                key == "download"
                    && matches!(
                        value.to_ascii_lowercase().as_str(),
                        "1" | "true" | "on" | "yes"
                    )
            })
        });
        let disposition = if safe && !download {
            "inline"
        } else {
            "attachment"
        };
        let filename = utf8_percent_encode(&file.filename, NON_ALPHANUMERIC);
        let fallback = file
            .filename
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                    ch
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let fallback = if fallback.is_empty() {
            "berkas"
        } else {
            &fallback
        };
        let mut response = Response::new(bytes)
            .with_header(
                header::CONTENT_TYPE,
                if safe {
                    file.mime.as_str()
                } else {
                    "application/octet-stream"
                },
            )
            .with_header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .with_header(header::CACHE_CONTROL, "private, max-age=3600")
            .with_header(
                header::CONTENT_DISPOSITION,
                format!("{disposition}; filename=\"{fallback}\"; filename*=UTF-8''{filename}"),
            );
        if mime != "application/pdf" {
            response = response.with_header(header::CONTENT_SECURITY_POLICY, "sandbox");
        }
        Ok(response)
    })
    .await
}

pub(crate) async fn archive_versions(request: Request) -> Response {
    let form = match validate_query::<PortalArchiveVersionIndexRequest>(&request, &[]) {
        Ok(form) => form,
        Err(response) => return *response,
    };
    handle(&request, "Gagal memuat riwayat arsip", async |context| {
        let dataset = request.route("dataset").unwrap_or_default();
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        let archive = DataArchive::new(config.clone());
        if !archive.archives(dataset) {
            return Ok(error("Data ini tidak diarsipkan.", 404, true));
        }
        let versions = archive.versions(context.access.owner(), dataset, None).await?;
        let mut groups = Vec::<(&str, Vec<&Version>)>::new();
        for version in &versions {
            if let Some((_, group)) = groups.iter_mut().find(|(hash, _)| *hash == version.params_hash) {
                group.push(version);
            } else {
                groups.push((&version.params_hash, vec![version]));
            }
        }
        let groups: Vec<Value> = groups.into_iter().map(|(hash, versions)| {
            let first = versions[0];
            json!({"params_hash":hash,"subject":versions.iter().find_map(|version| version.subject.as_deref().filter(|subject| !subject.is_empty())),
                "params":empty_array(first.params.as_ref().unwrap_or(&Value::Null)), "versions":versions.len(),
                "open_suspects":versions.iter().filter(|version| version.status == Version::STATUS_SUSPECT).count(),
                "last_seen_at":iso(first.last_seen_at)})
        }).collect();
        let selected = form.params_hash.as_deref().or_else(|| {
            groups.iter().find(|group| group["open_suspects"].as_u64().unwrap_or(0) > 0)
                .or_else(|| groups.first())?["params_hash"].as_str()
        });
        let chosen = versions.iter().filter(|version| Some(version.params_hash.as_str()) == selected);
        let current = current(chosen.clone());
        let versions: Vec<_> = chosen.map(|version| {
            let mut data = version_data(version);
            data["is_current"] = json!(current == Some(version.id));
            data
        }).collect();
        Ok(success("Archive versions retrieved", json!({"data":{
            "dataset":dataset,"label":label(config,dataset),"groups":groups,"selected_params_hash":selected,"versions":versions
        }}), Value::Null))
    }).await
}

#[derive(Clone, Copy)]
enum VersionAction {
    Show,
    Export,
    Accept,
    Reject,
}

async fn archive_version(request: Request, action: VersionAction) -> Response {
    let failure = match action {
        VersionAction::Show => "Gagal memuat versi arsip",
        VersionAction::Export => "Gagal mengekspor versi",
        VersionAction::Accept => "Gagal menerima versi",
        VersionAction::Reject => "Gagal menolak versi",
    };
    handle(&request, failure, async |context| {
        let config = laravel::config();
        let config = config.section::<PortalConfig>();
        let archive = DataArchive::new(config.clone());
        let owner = context.access.owner();
        let missing = || error("Versi tidak ditemukan.", 404, true);
        let Some(id) = request.route("version").and_then(|id| id.parse::<i64>().ok()) else {
            return Ok(missing());
        };
        let Some(version) = archive.find(owner, id).await? else {
            return Ok(missing());
        };
        if matches!(action, VersionAction::Accept | VersionAction::Reject) {
            let accept = matches!(action, VersionAction::Accept);
            if version.status != Version::STATUS_SUSPECT && !(accept && version.status == Version::STATUS_REJECTED) {
                return Ok(error(if accept {"Versi ini tidak sedang ditahan."} else {"Versi ini tidak sedang menunggu pemeriksaan."},409,true));
            }
            let Some(version) = archive.resolve(&context.portal.repository.snapshots, owner, id, accept).await? else {
                return Ok(missing());
            };
            let message = if accept {"Data portal diterima dan sekarang ditampilkan."} else {"Data portal ditolak. WeCIC tetap menampilkan data tersimpan."};
            return Ok(success(message, json!({"data":{"version":version_data(&version)}}), Value::Null));
        }
        let mut payload = (*version.payload).clone();
        strip_write_links(&mut payload);
        let label = label(config, &version.dataset);
        if matches!(action, VersionAction::Export) {
            let now = laravel::now().timestamp();
            let date = version.last_seen_at.unwrap_or(now).strftime("%Y%m%d-%H%M%S").to_string();
            let dataset = version.dataset.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "-");
            return Ok(Response::new(Json(json!({"exported_at":iso(Some(now)),
                "source":"WeCIC (arsip lokal dari portal kampus)","label":label,"version":version_data(&version),"payload":payload})))
                .with_header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"mycic-arsip-{dataset}-{date}.json\"")));
        }
        let versions = archive.versions(owner, &version.dataset, Some(&version.params_hash)).await?;
        let baseline = archive.baseline(&version).await?;
        let comparison = baseline.as_ref().map(|baseline| {
            let mut before = (*baseline.payload).clone();
            strip_write_links(&mut before);
            compare(config, Some(&version.dataset), &before, &payload, Some(200))
        });
        Ok(success("Archive version retrieved",json!({"data":{
            "version":version_data(&version),"label":label,"is_current":current(versions.iter()) == Some(id),
            "payload":payload,"baseline":baseline.as_ref().map(version_data),
            "diff":comparison.as_ref().map(|diff| diff.changes.as_slice()).unwrap_or_default(),
            "diff_total":comparison.as_ref().map_or(0, |diff| diff.total),
            "diff_truncated":comparison.is_some_and(|diff| diff.truncated),
        }}),Value::Null))
    }).await
}

pub(crate) async fn show_archive_version(request: Request) -> Response {
    archive_version(request, VersionAction::Show).await
}

pub(crate) async fn export_archive_version(request: Request) -> Response {
    archive_version(request, VersionAction::Export).await
}

pub(crate) async fn accept_archive_version(request: Request) -> Response {
    archive_version(request, VersionAction::Accept).await
}

pub(crate) async fn reject_archive_version(request: Request) -> Response {
    archive_version(request, VersionAction::Reject).await
}

use laravel::http::Request;
use laravel::view::View;
use laravel::{Result, abort, abort_unless};
use serde_json::{Value, json};

use crate::config::portal::PortalConfig;
use crate::snapshots::{ArchiveDiff, DataArchive, SnapshotError, compare};

use super::{access, lower_hex, query, render};

pub(crate) async fn index(request: Request) -> Result<View> {
    render(&request, "archive.index", Value::Null)
}

pub(crate) async fn show(request: Request) -> Result<View> {
    let dataset = request.route("dataset").ok_or_else(|| abort(404))?;
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let archive = DataArchive::new(portal.clone());
    abort_unless(archive.archives(dataset), 404)?;

    let mut params_hash = query(&request, "params_hash");
    if params_hash.is_none()
        && let Some(version) = query(&request, "version")
            .filter(|value| super::numeric(value))
            .and_then(|value| value.parse().ok())
    {
        params_hash = archive
            .find(access(&request)?.owner(), version)
            .await
            .map_err(archive_error)?
            .filter(|linked| linked.dataset == dataset)
            .map(|linked| linked.params_hash);
    }

    render(
        &request,
        "archive.show",
        json!({
            "dataset": dataset,
            "label": label(portal, dataset),
            "paramsHash": params_hash.filter(|value| lower_hex(value, 32)),
        }),
    )
}

pub(crate) async fn print(request: Request) -> Result<View> {
    let id = request
        .route("version")
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| abort(404))?;
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let archive = DataArchive::new(portal.clone());
    let version = archive
        .find(access(&request)?.owner(), id)
        .await
        .map_err(archive_error)?
        .ok_or_else(|| abort(404))?;
    let baseline = archive.baseline(&version).await.map_err(archive_error)?;
    let diff = baseline.as_ref().map(|baseline| {
        compare(
            portal,
            Some(&version.dataset),
            &baseline.payload,
            &version.payload,
            Some(2000),
        )
    });

    render(
        &request,
        "archive.print",
        json!({
            "version": version,
            "label": label(portal, &version.dataset),
            "baseline": baseline,
            "diff": diff.map(view_diff),
            "entries": view_diff(compare(portal, None, &json!([]), &version.payload, None)),
            "printed_at": laravel::now().timestamp(),
        }),
    )
}

fn view_diff(diff: ArchiveDiff) -> Value {
    json!({
        "changes": diff.changes.into_iter().map(|change| json!({
            "path": change.path, "old": change.before, "new": change.after,
        })).collect::<Vec<_>>(),
        "total": diff.total,
        "truncated": diff.truncated,
    })
}

fn label<'a>(config: &'a PortalConfig, dataset: &'a str) -> &'a str {
    config
        .datasets
        .get(dataset)
        .and_then(|settings| settings.archive.as_ref())
        .and_then(|archive| archive["label"].as_str())
        .unwrap_or(dataset)
}

fn archive_error(error: SnapshotError) -> laravel::Error {
    match error {
        SnapshotError::Framework(error) => error,
        _ => abort(500),
    }
}

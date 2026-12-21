use super::*;
use crate::actions::{
    CredentialBinding, OutboxAction, OutboxError, OutboxItem, OutboxStatus, PortalOperationTracker,
    PortalOutbox, StorageError,
};
use laravel::time::Timestamp;

const NOT_FOUND: &str = "Item antrean tidak ditemukan atau sudah diproses.";

pub(super) fn outbox() -> PortalOutbox {
    PortalOutbox::new(laravel::config().section::<PortalConfig>())
}

pub(super) fn storage(error: StorageError) -> SnapshotError {
    laravel::Error::new(500, error).into()
}

pub(super) async fn run_submission<F, Fut, T>(job: F) -> Result<T, SnapshotError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = T>,
    T: Send + 'static,
{
    // The submission service's progress callbacks produce non-Send futures.
    static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let permit = WORKERS
        .acquire()
        .await
        .expect("submission workers are never closed");
    let runtime = tokio::runtime::Handle::current();
    laravel::task::spawn_blocking(move || {
        let _permit = permit;
        runtime.block_on(async move { job().await })
    })
    .await
    .map_err(|error| laravel::Error::new(500, error).into())
}

pub(super) fn deadline(value: Option<&str>) -> Option<Timestamp> {
    let value = value?;
    value.parse().ok().or_else(|| {
        let value = value.replace(' ', "T");
        let value = if value.len() == 10 {
            format!("{value}T00:00:00")
        } else {
            value
        };
        format!("{value}+07:00").parse().ok()
    })
}

fn api_id(item: &OutboxItem) -> Option<u64> {
    // JavaScript numbers preserve all 52 bits from the random queue identifier.
    u64::from_str_radix(item.id.get(..13)?, 16).ok()
}

fn pending(item: &OutboxItem) -> bool {
    matches!(item.status, OutboxStatus::Queued | OutboxStatus::Sending)
}

fn api_item(item: &OutboxItem) -> Value {
    let action_label = match item.action.as_str() {
        "assignment_upload" => "Upload tugas",
        "exam_upload" => "Upload ujian",
        _ => "Absensi",
    };
    let status_label = match item.status {
        OutboxStatus::Queued => "Menunggu portal",
        OutboxStatus::Sending => "Sedang dikirim",
        OutboxStatus::Sent => "Terkirim",
        OutboxStatus::Failed => "Gagal",
        OutboxStatus::Unverified => "Belum pasti terkirim",
        OutboxStatus::Expired => "Tenggat lewat",
    };
    let mut body = json!(item);
    body.as_object_mut().unwrap().remove("confirmed_at");
    body.as_object_mut().unwrap().append(
        json!({
            "id":api_id(item), "action_label":action_label, "subject":null, "url":null,
            "status_label":status_label, "match_keys":[],
            "deadline_passed":item.deadline_at.is_some_and(|deadline| deadline < Timestamp::now()),
        })
        .as_object_mut()
        .unwrap(),
    );
    body
}

pub(super) async fn enqueue(
    request: &Request,
    context: &Context,
    action: OutboxAction,
    due: Option<Timestamp>,
) -> Outcome {
    let binding = PortalSession::of(request)
        .and_then(|session| session.get::<String>("portal_outbox_credential"))
        .map_or(CredentialBinding::Unverifiable, CredentialBinding::Bound);
    let item = match outbox()
        .queue(
            context.access.owner(),
            action,
            binding,
            due,
            request.header("idempotency-key"),
        )
        .await
    {
        Ok(item) => item,
        Err(OutboxError::Disabled) => {
            return Ok(
                crate::http::middleware::EnsurePortalOnline::<PortalData>::offline_response(),
            );
        }
        Err(OutboxError::Storage(error)) => return Err(storage(error)),
    };
    let what = match item.action.as_str() {
        "assignment_upload" => "File tugas",
        "exam_upload" => "Jawaban ujian",
        _ => "Kode absen",
    };
    let deadline = item.deadline_at.map_or_else(
        || {
            " Kalau waktunya sudah ditutup portal, kiriman akan ditolak dan kamu diberi tahu."
                .to_owned()
        },
        |deadline| {
            let local = deadline.to_zoned_datetime(jiff::tz::offset(7).to_time_zone());
            let months = [
                "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des",
            ];
            format!(
                " Tenggatnya {} {} {}; lewat dari itu WeCIC tidak akan mengirimnya.",
                local.day(),
                months[local.month() as usize - 1],
                local.strftime("%Y %H:%M")
            )
        },
    );
    Ok(action_response(
        true,
        &format!(
            "Belum terkirim ke portal. {what} disimpan di antrean WeCIC dan dikirim otomatis begitu portal kampus bisa diakses.{deadline}"
        ),
        json!({"status":"queued_offline","outbox_item":api_item(&item)}),
        202,
        Value::Null,
    ))
}

pub(crate) async fn outbox_index(request: Request) -> Response {
    handle(&request, "Gagal memuat antrean offline", async |context| {
        let items = outbox()
            .items(context.access.owner())
            .await
            .map_err(storage)?;
        Ok(success(
            "Outbox retrieved successfully",
            json!({"data":{
                "queued_count":items.iter().filter(|item| pending(item)).count(),
                "items":items.iter().map(api_item).collect::<Vec<_>>(),
                "offline":context.access.is_offline(),
                "enabled":laravel::config().section::<PortalConfig>().outbox.enabled,
            }}),
            Value::Null,
        ))
    })
    .await
}

pub(crate) async fn outbox_cancel(request: Request) -> Response {
    handle(
        &request,
        "Gagal membatalkan item antrean",
        async |context| {
            let owner = context.access.owner();
            let Some(id) = request.route("item").and_then(|id| id.parse::<u64>().ok()) else {
                return Ok(error(NOT_FOUND, 404, true));
            };
            let outbox = outbox();
            let items = outbox.items(owner).await.map_err(storage)?;
            let mut matching = items.iter().filter(|item| api_id(item) == Some(id));
            if let Some(item) = matching.next()
                && matching.next().is_none()
                && outbox.cancel(owner, &item.id).await.map_err(storage)?
            {
                let count = outbox
                    .items(owner)
                    .await
                    .map_err(storage)?
                    .iter()
                    .filter(|item| item.status == OutboxStatus::Queued)
                    .count();
                return Ok(success(
                    "Outbox item cancelled",
                    json!({"data":{"queued_count":count}}),
                    Value::Null,
                ));
            }
            Ok(error(NOT_FOUND, 404, true))
        },
    )
    .await
}

pub(crate) async fn operation_status(request: Request) -> Response {
    handle(&request, "Gagal memuat status operasi", async |_| {
        let id = request.route("operation").unwrap_or_default();
        let session = PortalSession::of(&request).map(|session| session.id());
        let operation = PortalOperationTracker.get(id).await.map_err(storage)?;
        let Some(operation) =
            operation.filter(|operation| session.is_some() && operation.session_id == session)
        else {
            return Ok(action_response(
                false,
                "Operasi tidak ditemukan.",
                Value::Null,
                404,
                Value::Null,
            ));
        };
        let mut data = json!(operation);
        let fields = data.as_object_mut().unwrap();
        let stage = fields.remove("stage").unwrap_or(json!("connecting"));
        fields.insert("status".into(), stage);
        fields.remove("session_id");
        Ok(action_response(
            true,
            "Operation status retrieved successfully.",
            data,
            200,
            Value::Null,
        ))
    })
    .await
}

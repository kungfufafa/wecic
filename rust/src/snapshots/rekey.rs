use std::{collections::HashSet, hash::Hash};

use laravel::{
    Result,
    db::{self, FromRow, col, values},
};

pub(super) async fn move_owner(from: &str, to: &str) -> Result<()> {
    if from == to {
        return Ok(());
    }
    db::transaction(async |_| {
        for table in ["portal_offline_accounts", "notebook_ai_consents"] {
            if db::table(table)
                .filter(col("owner_hash").eq(to))
                .exists()
                .await?
            {
                db::table(table)
                    .filter(col("owner_hash").eq(from))
                    .delete()
                    .await?;
            }
            update_owner(table, from, to).await?;
        }
        move_unique::<(i64, String, String, String, i64), _>(
            "portal_archive_versions",
            &["id", "dataset", "params_hash", "content_hash", "sighting"],
            from,
            to,
            |(id, dataset, params, content, sighting)| (id, (dataset, params, content, sighting)),
        )
        .await?;
        for (table, column) in [
            ("portal_archived_files", "source_url"),
            ("portal_notifications", "dedupe_key"),
        ] {
            move_unique::<(i64, String), _>(table, &["id", column], from, to, |row| row).await?;
        }
        for table in ["notebooks", "portal_push_tokens", "portal_outbox_items"] {
            update_owner(table, from, to).await?;
        }
        Ok(())
    })
    .await
}

async fn update_owner(table: &str, from: &str, to: &str) -> Result<()> {
    db::table(table)
        .filter(col("owner_hash").eq(from))
        .update(values! { "owner_hash": to })
        .await?;
    Ok(())
}

async fn move_unique<Row: FromRow, Key: Eq + Hash>(
    table: &str,
    columns: &[&str],
    from: &str,
    to: &str,
    signature: impl Fn(Row) -> (i64, Key),
) -> Result<()> {
    let records = |owner: &str| {
        db::table(table)
            .filter(col("owner_hash").eq(owner))
            .select(columns.to_vec())
            .get::<Row>()
    };
    let legacy = records(from).await?;
    if legacy.is_empty() {
        return Ok(());
    }
    let taken: HashSet<_> = records(to)
        .await?
        .into_iter()
        .map(|row| signature(row).1)
        .collect();
    let duplicates: Vec<_> = legacy
        .into_iter()
        .map(signature)
        .filter_map(|(id, key)| taken.contains(&key).then_some(id))
        .collect();
    if !duplicates.is_empty() {
        db::table(table)
            .filter(col("id").is_in(duplicates))
            .delete()
            .await?;
    }
    update_owner(table, from, to).await
}

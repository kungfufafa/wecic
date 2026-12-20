pub mod ai;
pub mod artifacts;
pub mod reviews;

use laravel::db::Builder;

use crate::models::Notebook;

fn owned_notebook(owner_hash: &str, notebook_id: i64) -> Builder<Notebook> {
    Notebook::query().filter(Notebook::for_owner(owner_hash) & Notebook::id.eq(notebook_id))
}

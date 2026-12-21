mod notebook;
mod portal;
mod records;

pub use notebook::*;
pub use portal::*;
pub use records::*;

fn uses_sqlite() -> bool {
    #[cfg(feature = "sqlite")]
    {
        laravel::db::default_connection()
            .is_ok_and(|connection| connection.driver() == laravel::db::Driver::Sqlite)
    }
    #[cfg(not(feature = "sqlite"))]
    {
        false
    }
}

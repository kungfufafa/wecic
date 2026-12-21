mod notebook;
mod portal;
mod records;

pub use notebook::*;
pub use portal::*;
pub use records::*;

use laravel::model::Faker;

fn owner_hash(fake: &mut Faker) -> String {
    format!("student_{:016x}", fake.number(u64::MIN..=u64::MAX))
}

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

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

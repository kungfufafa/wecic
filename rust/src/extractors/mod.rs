mod common;
mod dates;

pub mod advising;
pub mod announcement;
pub mod classes;
pub mod dashboard;
pub mod financial_history;
pub mod khs;
pub mod krs;
pub mod krs_detail;
pub mod krs_page;
pub mod library;
pub mod portal_context;
pub mod profile;
pub mod sipandai_classes;
pub mod skkm;
pub mod skripsi;
pub mod student_course;
pub mod thesis_repository;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractionError {
    LoginPage,
    MissingPortalContext,
    InvalidKrsId,
    MissingAnnouncementList,
    MissingRepositoryTable,
}

impl std::fmt::Display for ExtractionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::LoginPage => "Portal returned the login page",
            Self::MissingPortalContext => {
                "Dashboard has neither an academic period nor a sidebar menu"
            }
            Self::InvalidKrsId => "Id KRS harus berupa angka.",
            Self::MissingAnnouncementList => "announcement list not found on the page",
            Self::MissingRepositoryTable => "Tabel repositori tidak ditemukan di halaman 1.",
        })
    }
}

impl std::error::Error for ExtractionError {}

pub(crate) fn ensure_not_login(html: &str) -> Result<(), ExtractionError> {
    if common::re!(r#"(?i)<input[^>]+name\s*=\s*["']txt_password["']"#).is_match(html) {
        Err(ExtractionError::LoginPage)
    } else {
        Ok(())
    }
}

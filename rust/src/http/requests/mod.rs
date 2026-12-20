//! Typed ports of the PHP FormRequests. Validate with `FormRequest::validate_input`
//! before dispatching to a controller; this applies PHP's raw-input rules before
//! deserialization (which would otherwise hide wrong types and missing values).

mod date;
mod mime;
#[cfg(test)]
mod tests;
mod validation;

pub use validation::{FormErrors, FormRequest, Input, RequestContext, Uploads};

mod hooks;
mod notebook;
mod portal;
mod sipandai;

pub use hooks::{
    AttendanceShortcutContext, NotebookAiSettingsContext, NotebookMessagePractice,
    NotebookStudioOptions, NotebookStudioPractice, portal_password_trim_exceptions,
};
pub use notebook::*;
pub use portal::*;
pub use sipandai::*;

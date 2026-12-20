use super::{FormErrors, FormRequest, Input, RequestContext, Uploads, date, hooks::*};
use jiff::{ZonedDateTime, tz::TimeZone};
use laravel::http::UploadedFile;
use serde_json::Value;
use std::sync::LazyLock;

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiAssignmentDeleteRequest {
    pub id: i64,
    pub idx: i64,
    pub pertemuan: i64,
    pub courses_id: Option<i64>,
}

impl FormRequest for SipandaiAssignmentDeleteRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("id", &["required", "integer", "min:1"]),
        ("idx", &["required", "integer", "min:1"]),
        ("pertemuan", &["required", "integer", "min:1"]),
        ("courses_id", &["nullable", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Parameter id wajib diisi."),
        ("id.integer", "Parameter id harus berupa angka."),
        ("idx.required", "Parameter idx wajib diisi."),
        ("idx.integer", "Parameter idx harus berupa angka."),
        ("pertemuan.required", "Parameter pertemuan wajib diisi."),
        (
            "pertemuan.integer",
            "Parameter pertemuan harus berupa angka.",
        ),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("id", "submission identifier"),
        ("idx", "discussion identifier"),
        ("pertemuan", "meeting number"),
        ("courses_id", "course identifier"),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_assignment_delete(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiAssignmentUploadRequest {
    pub courses_id: i64,
    pub meeting_id: Option<i64>,
    pub id: Option<i64>,
    pub pertemuan: Option<i64>,
    pub attachment: Option<UploadedFile>,
    pub form_values: Option<Value>,
    pub deadline: Option<String>,
    pub allow_closed: Option<bool>,
}

impl FormRequest for SipandaiAssignmentUploadRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("courses_id", &["required", "integer", "min:1"]),
        ("meeting_id", &["sometimes", "nullable", "integer", "min:1"]),
        ("id", &["sometimes", "nullable", "integer", "min:1"]),
        ("pertemuan", &["sometimes", "nullable", "integer", "min:1"]),
        (
            "attachment",
            &["required", "file", "mimes:pdf", "max:10240"],
        ),
        ("form_values", &["sometimes", "array"]),
        ("deadline", &["sometimes", "nullable", "date"]),
        ("allow_closed", &["sometimes", "boolean"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("courses_id.required", "Parameter courses_id wajib diisi."),
        (
            "courses_id.integer",
            "Parameter courses_id harus berupa angka.",
        ),
        (
            "meeting_id.integer",
            "Parameter meeting_id harus berupa angka.",
        ),
        ("id.integer", "Parameter id harus berupa angka."),
        (
            "pertemuan.integer",
            "Parameter pertemuan harus berupa angka.",
        ),
        (
            "form_values.array",
            "Parameter form_values harus berupa object/array.",
        ),
        (
            "deadline.date",
            "Parameter deadline harus berupa tanggal yang valid.",
        ),
        ("attachment.required", "File tugas wajib diunggah."),
        ("attachment.file", "Lampiran tugas tidak valid."),
        ("attachment.mimes", "File tugas harus berformat PDF."),
        ("attachment.max", "Ukuran file tugas maksimal 10 MB."),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("courses_id", "course identifier"),
        ("meeting_id", "meeting identifier"),
        ("id", "discussion identifier"),
        ("pertemuan", "meeting number"),
        ("attachment", "assignment attachment"),
        ("form_values", "form override values"),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_assignment_upload(input, context);
    }
    fn after(
        input: &Input,
        uploads: &Uploads,
        context: &RequestContext<'_>,
        errors: &mut FormErrors,
    ) {
        after_assignment_upload(input, uploads, context, errors);
    }
    fn attach(&mut self, uploads: &Uploads) {
        self.attachment = uploads.get("attachment").cloned();
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiAttendanceRequest {
    pub courseid: Option<i64>,
    pub modulesid: Option<i64>,
    pub kode: String,
    pub pertemuan: Option<i64>,
    pub form_values: Option<Value>,
    pub shortcut_context: Option<AttendanceShortcutContext>,
    pub deadline: Option<String>,
}

impl FormRequest for SipandaiAttendanceRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("courseid", &["sometimes", "nullable", "integer", "min:1"]),
        ("modulesid", &["sometimes", "nullable", "integer", "min:1"]),
        ("kode", &["required", "string", "min:1"]),
        ("pertemuan", &["sometimes", "nullable", "integer", "min:1"]),
        ("form_values", &["sometimes", "array"]),
        ("form_values.*", &["nullable", "string"]),
        ("shortcut_context", &["sometimes", "array"]),
        (
            "shortcut_context.class_id",
            &["required_with:shortcut_context", "integer", "min:1"],
        ),
        (
            "shortcut_context.dosen_id",
            &["required_with:shortcut_context", "integer", "min:1"],
        ),
        (
            "shortcut_context.course_id",
            &["required_with:shortcut_context", "integer", "min:1"],
        ),
        ("deadline", &["sometimes", "nullable", "date"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("courseid.required", "Parameter courseid wajib diisi."),
        ("courseid.integer", "Parameter courseid harus berupa angka."),
        ("modulesid.required", "Parameter modulesid wajib diisi."),
        (
            "modulesid.integer",
            "Parameter modulesid harus berupa angka.",
        ),
        (
            "kode.required",
            "Parameter kode (kode QR/unix) wajib diisi.",
        ),
        ("kode.string", "Parameter kode harus berupa string."),
        (
            "pertemuan.integer",
            "Parameter pertemuan harus berupa angka.",
        ),
        (
            "form_values.array",
            "Parameter form_values harus berupa object/array.",
        ),
        (
            "shortcut_context.array",
            "Parameter shortcut_context harus berupa object.",
        ),
        (
            "shortcut_context.class_id.required_with",
            "shortcut_context.class_id wajib diisi saat menggunakan konteks kelas.",
        ),
        (
            "shortcut_context.dosen_id.required_with",
            "shortcut_context.dosen_id wajib diisi saat menggunakan konteks kelas.",
        ),
        (
            "shortcut_context.course_id.required_with",
            "shortcut_context.course_id wajib diisi saat menggunakan konteks kelas.",
        ),
        (
            "deadline.date",
            "Parameter deadline harus berupa tanggal yang valid.",
        ),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("courseid", "course identifier (courseid)"),
        ("modulesid", "discussion/module identifier (modulesid)"),
        ("kode", "QR/unix attendance code"),
        ("pertemuan", "meeting number"),
        ("form_values", "form override values"),
        ("shortcut_context", "attendance shortcut context"),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_attendance(input, context);
    }
    fn after(
        input: &Input,
        uploads: &Uploads,
        context: &RequestContext<'_>,
        errors: &mut FormErrors,
    ) {
        after_attendance(input, uploads, context, errors);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiExamDetailRequest {
    pub id: i64,
}

impl FormRequest for SipandaiExamDetailRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("id", &["required", "integer", "min:1"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Parameter id wajib diisi."),
        ("id.integer", "Parameter id harus berupa angka."),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_route_id(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiExamUploadRequest {
    pub id: i64,
    pub attachment: Option<UploadedFile>,
    pub form_values: Option<Value>,
    pub deadline: Option<String>,
}

impl FormRequest for SipandaiExamUploadRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("id", &["required", "integer", "min:1"]),
        (
            "attachment",
            &["required", "file", "mimes:pdf,zip,rar", "max:20480"],
        ),
        ("form_values", &["sometimes", "array"]),
        ("deadline", &["sometimes", "nullable", "date"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Parameter id wajib diisi."),
        ("id.integer", "Parameter id harus berupa angka."),
        ("attachment.required", "File ujian wajib diunggah."),
        ("attachment.file", "Lampiran ujian tidak valid."),
        (
            "attachment.mimes",
            "File ujian harus berupa PDF, ZIP, atau RAR.",
        ),
        ("attachment.max", "Ukuran file ujian maksimal 20 MB."),
        (
            "form_values.array",
            "Parameter form_values harus berupa object/array.",
        ),
        (
            "deadline.date",
            "Parameter deadline harus berupa tanggal yang valid.",
        ),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("id", "exam identifier"),
        ("attachment", "exam attachment"),
        ("form_values", "form override values"),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_exam_upload(input, context);
    }
    fn attach(&mut self, uploads: &Uploads) {
        self.attachment = uploads.get("attachment").cloned();
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiFlowRequest {
    pub id: i64,
    pub dosen_id: Option<i64>,
    pub course_id: i64,
    pub courses_id: Option<i64>,
    pub pertemuan: i64,
    pub meeting_id: Option<i64>,
}

impl FormRequest for SipandaiFlowRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("id", &["required", "integer", "min:1"]),
        ("dosen_id", &["sometimes", "nullable", "integer", "min:1"]),
        ("course_id", &["required", "integer", "min:1"]),
        ("courses_id", &["sometimes", "nullable", "integer", "min:1"]),
        ("pertemuan", &["required", "integer", "min:1"]),
        ("meeting_id", &["sometimes", "nullable", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_flow(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct SipandaiMeetingDetailRequest {
    pub meeting_id: i64,
    pub courses_id: i64,
}

impl SipandaiAssignmentDeleteRequest {
    pub fn submission_id(&self) -> i64 {
        self.id
    }
    pub fn discussion_id(&self) -> i64 {
        self.idx
    }
    pub fn meeting_number(&self) -> i64 {
        self.pertemuan
    }
    pub fn course_id(&self) -> Option<i64> {
        self.courses_id
    }
}

impl SipandaiAssignmentUploadRequest {
    pub fn course_id(&self) -> i64 {
        self.courses_id
    }
    pub fn discussion_id(&self) -> i64 {
        self.id.unwrap_or_default()
    }
    pub fn meeting_id(&self) -> i64 {
        self.meeting_id.unwrap_or_default()
    }
    pub fn meeting_number(&self) -> i64 {
        self.pertemuan.unwrap_or_default()
    }
    pub fn has_direct_assignment_payload(&self) -> bool {
        self.id.is_some() && self.pertemuan.is_some()
    }
    pub fn has_meeting_context(&self) -> bool {
        self.meeting_id.is_some()
    }
    pub fn form_values(&self) -> Value {
        portal_values(self.form_values.as_ref())
    }
    pub fn allow_closed(&self) -> bool {
        self.allow_closed.unwrap_or_default()
    }
    pub fn deadline(&self) -> Option<ZonedDateTime> {
        self.deadline_in(default_timezone())
    }
    pub fn deadline_in(&self, zone: &TimeZone) -> Option<ZonedDateTime> {
        date::deadline(self.deadline.as_deref(), zone)
    }
    pub fn attachment(&self) -> &UploadedFile {
        self.attachment
            .as_ref()
            .expect("Assignment attachment is not available")
    }
}

impl SipandaiAttendanceRequest {
    pub fn has_direct_attendance_payload(&self) -> bool {
        self.courseid.is_some() && self.modulesid.is_some()
    }
    pub fn has_shortcut_context(&self) -> bool {
        self.shortcut_context.is_some()
    }
    pub fn course_id(&self) -> i64 {
        self.courseid.unwrap_or_default()
    }
    pub fn discussion_id(&self) -> i64 {
        self.modulesid.unwrap_or_default()
    }
    pub fn meeting_number(&self) -> Option<i64> {
        self.pertemuan
    }
    pub fn form_values(&self) -> Input {
        fn nonempty(value: &Value) -> bool {
            value.as_str().is_some_and(|text| !text.is_empty())
        }
        match self.form_values.as_ref() {
            Some(Value::Object(values)) => values
                .iter()
                .filter(|(_, value)| nonempty(value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            Some(Value::Array(values)) => values
                .iter()
                .enumerate()
                .filter(|(_, value)| nonempty(value))
                .map(|(index, value)| (index.to_string(), value.clone()))
                .collect(),
            _ => Input::new(),
        }
    }
    pub fn deadline(&self) -> Option<ZonedDateTime> {
        self.deadline_in(default_timezone())
    }
    pub fn deadline_in(&self, zone: &TimeZone) -> Option<ZonedDateTime> {
        date::deadline(self.deadline.as_deref(), zone)
    }
    pub fn shortcut_context(&self) -> Option<&AttendanceShortcutContext> {
        self.shortcut_context.as_ref()
    }
}

impl SipandaiExamDetailRequest {
    pub fn exam_id(&self) -> i64 {
        self.id
    }
}

impl SipandaiExamUploadRequest {
    pub fn exam_id(&self) -> i64 {
        self.id
    }
    pub fn form_values(&self) -> Value {
        portal_values(self.form_values.as_ref())
    }
    pub fn deadline(&self) -> Option<ZonedDateTime> {
        self.deadline_in(default_timezone())
    }
    pub fn deadline_in(&self, zone: &TimeZone) -> Option<ZonedDateTime> {
        date::deadline(self.deadline.as_deref(), zone)
    }
    pub fn attachment(&self) -> &UploadedFile {
        self.attachment
            .as_ref()
            .expect("Exam attachment is not available")
    }
}

impl SipandaiMeetingDetailRequest {
    pub fn meeting_id(&self) -> String {
        self.meeting_id.to_string()
    }
    pub fn courses_id(&self) -> String {
        self.courses_id.to_string()
    }
}

fn portal_values(values: Option<&Value>) -> Value {
    values
        .filter(|value| value.is_object() || value.is_array())
        .cloned()
        .unwrap_or_else(|| Value::Object(Input::new()))
}

fn default_timezone() -> &'static TimeZone {
    static JAKARTA: LazyLock<TimeZone> = LazyLock::new(|| {
        TimeZone::get("Asia/Jakarta").unwrap_or_else(|_| jiff::tz::offset(7).to_time_zone())
    });
    &JAKARTA
}

impl FormRequest for SipandaiMeetingDetailRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("meeting_id", &["required", "integer", "min:1"]),
        ("courses_id", &["required", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("meeting_id.required", "Parameter meeting_id wajib diisi."),
        (
            "meeting_id.integer",
            "Parameter meeting_id harus berupa angka.",
        ),
        ("meeting_id.min", "Parameter meeting_id tidak valid."),
        (
            "courses_id.required",
            "Parameter courses_id wajib diisi. Buka pertemuan dari halaman Kelas.",
        ),
        (
            "courses_id.integer",
            "Parameter courses_id harus berupa angka.",
        ),
        ("courses_id.min", "Parameter courses_id tidak valid."),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_meeting(input, context);
    }
}

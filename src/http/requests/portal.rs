use super::{FormErrors, FormRequest, Input, RequestContext, hooks::*};
use laravel::http::Method;
use serde_json::Value;

#[laravel::input]
#[validate(form = "default")]
pub struct ApiFormRequest {}

impl FormRequest for ApiFormRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[];
}

#[laravel::input]
#[validate(form = "default")]
pub struct ClassDetailRequest {
    pub id: i64,
    pub dosen_id: Option<i64>,
    pub course_id: Option<i64>,
}

impl FormRequest for ClassDetailRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "id",
            &["required", "integer", "min:1", "digits_between:1,10"],
        ),
        (
            "dosen_id",
            &[
                "sometimes",
                "nullable",
                "integer",
                "min:1",
                "required_with:course_id",
            ],
        ),
        (
            "course_id",
            &[
                "sometimes",
                "nullable",
                "integer",
                "min:1",
                "digits_between:1,10",
                "required_with:dosen_id",
            ],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Parameter id wajib diisi."),
        ("id.integer", "Parameter id harus berupa angka."),
        (
            "id.min",
            "Parameter id harus berupa angka positif yang valid.",
        ),
        (
            "id.digits_between",
            "Parameter id harus berupa angka positif yang valid.",
        ),
        (
            "dosen_id.required_with",
            "Parameter dosen_id wajib diisi jika course_id dikirim.",
        ),
        ("dosen_id.integer", "Parameter dosen_id harus berupa angka."),
        (
            "dosen_id.min",
            "Parameter dosen_id harus berupa angka positif yang valid.",
        ),
        (
            "course_id.required_with",
            "Parameter course_id wajib diisi jika dosen_id dikirim.",
        ),
        (
            "course_id.integer",
            "Parameter course_id harus berupa angka.",
        ),
        (
            "course_id.min",
            "Parameter course_id harus berupa angka positif yang valid.",
        ),
        (
            "course_id.digits_between",
            "Parameter course_id harus berupa angka positif yang valid.",
        ),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_route_id(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalAccountDestroyRequest {
    pub confirm: bool,
}

impl FormRequest for PortalAccountDestroyRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("confirm", &["required", "accepted"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "confirm.required",
            "Konfirmasi dulu sebelum menghapus akun.",
        ),
        (
            "confirm.accepted",
            "Konfirmasi dulu sebelum menghapus akun.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalAnnouncementRequest {
    pub page: Option<i64>,
}

impl PortalAnnouncementRequest {
    pub fn page(&self) -> Option<i64> {
        self.page
    }
}

impl FormRequest for PortalAnnouncementRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("page", &["sometimes", "integer", "min:1", "max:500"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("page.integer", "Nomor halaman harus berupa angka."),
        ("page.min", "Nomor halaman minimal 1."),
        ("page.max", "Nomor halaman maksimal 500."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalArchiveClassRequest {
    pub id: i64,
}

impl PortalArchiveClassRequest {
    pub fn class_id(&self) -> String {
        self.id.to_string()
    }
}

impl FormRequest for PortalArchiveClassRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("id", &["required", "integer", "min:1"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "id.required",
            "Pilih kelas yang materinya ingin diarsipkan.",
        ),
        ("id.integer", "Id kelas harus berupa angka."),
        ("id.min", "Id kelas tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalArchiveDestroyRequest {
    pub confirm: bool,
}

impl FormRequest for PortalArchiveDestroyRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("confirm", &["required", "accepted"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "confirm.required",
            "Konfirmasi dulu sebelum menghapus arsip.",
        ),
        (
            "confirm.accepted",
            "Konfirmasi dulu sebelum menghapus arsip.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalArchiveVersionIndexRequest {
    pub params_hash: Option<String>,
}

impl PortalArchiveVersionIndexRequest {
    pub fn params_hash(&self) -> Option<&str> {
        self.params_hash.as_deref()
    }
}

impl FormRequest for PortalArchiveVersionIndexRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[(
        "params_hash",
        &["sometimes", "string", "regex:^[0-9a-f]{32}$"],
    )];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("params_hash.string", "Penanda parameter tidak valid."),
        ("params_hash.regex", "Penanda parameter tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalBackgroundSyncRequest {
    pub enabled: bool,
    pub password: Option<String>,
}

impl FormRequest for PortalBackgroundSyncRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("enabled", &["required", "boolean"]),
        ("password", &["nullable", "string", "max:255"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("enabled.required", "Pilih aktif atau nonaktif."),
        ("enabled.boolean", "Pilih aktif atau nonaktif."),
        ("password.string", "Password tidak valid."),
        ("password.max", "Password maksimal 255 karakter."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalClassParameterRequest {
    pub id: i64,
    pub dosen_id: i64,
    pub course_id: i64,
}

impl FormRequest for PortalClassParameterRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "id",
            &["required", "integer", "min:1", "digits_between:1,10"],
        ),
        ("dosen_id", &["required", "integer", "min:1"]),
        (
            "course_id",
            &["required", "integer", "min:1", "digits_between:1,10"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Class ID (parameter \"id\") is required"),
        ("id.integer", "Class ID must be a number"),
        ("id.min", "Class ID must be a valid positive number"),
        (
            "id.digits_between",
            "Class ID must be a positive number of at most 10 digits",
        ),
        (
            "dosen_id.required",
            "Lecturer ID (parameter \"dosen_id\") is required",
        ),
        ("dosen_id.integer", "Lecturer ID must be a number"),
        (
            "dosen_id.min",
            "Lecturer ID must be a valid positive number",
        ),
        (
            "course_id.required",
            "Course ID (parameter \"course_id\") is required",
        ),
        ("course_id.integer", "Course ID must be a number"),
        (
            "course_id.min",
            "Course ID must be a valid positive number. Example: course_id=8810 or course_id=8861",
        ),
        (
            "course_id.digits_between",
            "Course ID must be a positive number of at most 10 digits",
        ),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("id", "class identifier"),
        ("dosen_id", "lecturer identifier"),
        ("course_id", "course identifier"),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalFileDownloadRequest {
    pub path: String,
    pub name: Option<String>,
}

impl PortalFileDownloadRequest {
    pub fn campus_path(&self) -> &str {
        &self.path
    }

    pub fn download_name(&self) -> Option<&str> {
        trimmed(self.name.as_deref())
    }
}

impl FormRequest for PortalFileDownloadRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("path", &["required", "string", "max:2048", "campus_file"]),
        ("name", &["sometimes", "nullable", "string", "max:255"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("path.required", "Parameter path wajib diisi."),
        ("path.string", "Parameter path harus berupa string."),
        ("name.string", "Parameter name harus berupa string."),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_download(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalKrsDetailRequest {
    pub id: i64,
}

impl PortalKrsDetailRequest {
    pub fn krs_id(&self) -> i64 {
        self.id
    }
}

impl FormRequest for PortalKrsDetailRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("id", &["required", "integer", "min:1"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Parameter id KRS wajib diisi."),
        ("id.integer", "Parameter id KRS harus berupa angka."),
        ("id.min", "Parameter id KRS harus berupa angka positif."),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_route_id(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalLoginRequest {
    pub username: String,
    pub password: String,
    pub background_sync: Option<bool>,
}

impl FormRequest for PortalLoginRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("username", &["required", "string", "max:255"]),
        ("password", &["required", "string", "max:255"]),
        ("background_sync", &["sometimes", "boolean"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("username.required", "Username dan password harus diisi"),
        ("password.required", "Username dan password harus diisi"),
        (
            "background_sync.boolean",
            "Pilihan sinkronisasi background tidak valid.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalNotificationIndexRequest {
    pub unread: Option<bool>,
    pub limit: Option<i64>,
    pub before: Option<i64>,
}

impl PortalNotificationIndexRequest {
    pub fn unread_only(&self) -> bool {
        self.unread.unwrap_or_default()
    }

    pub fn limit(&self) -> i64 {
        self.limit_with_default(30)
    }

    pub fn limit_with_default(&self, page_size: i64) -> i64 {
        self.limit.unwrap_or(page_size)
    }

    pub fn before(&self) -> Option<i64> {
        self.before
    }
}

impl FormRequest for PortalNotificationIndexRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("unread", &["sometimes", "boolean"]),
        ("limit", &["sometimes", "integer", "min:1", "max:50"]),
        ("before", &["sometimes", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "unread.boolean",
            "Filter belum dibaca harus true atau false.",
        ),
        ("limit.integer", "Jumlah notifikasi harus berupa angka."),
        ("limit.min", "Jumlah notifikasi minimal 1."),
        ("limit.max", "Jumlah notifikasi maksimal 50."),
        ("before.integer", "Penanda halaman harus berupa angka."),
        ("before.min", "Penanda halaman minimal 1."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalNotificationReadRequest {
    pub ids: Option<Vec<i64>>,
    pub all: Option<bool>,
    pub up_to: Option<i64>,
}

impl PortalNotificationReadRequest {
    pub fn ids(&self) -> Option<Vec<i64>> {
        (!self.all.unwrap_or_default()).then(|| unique(self.ids.as_deref().unwrap_or_default()))
    }

    pub fn up_to(&self) -> Option<i64> {
        self.up_to
    }
}

impl FormRequest for PortalNotificationReadRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "ids",
            &["required_without:all", "array", "min:1", "max:100"],
        ),
        ("ids.*", &["integer", "min:1"]),
        ("all", &["sometimes", "accepted"]),
        ("up_to", &["sometimes", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "ids.required_without",
            "Pilih notifikasi yang ingin ditandai, atau kirim all=true.",
        ),
        ("ids.array", "Daftar notifikasi tidak valid."),
        ("ids.min", "Pilih minimal satu notifikasi."),
        ("ids.max", "Maksimal 100 notifikasi sekaligus."),
        ("ids.*.integer", "Id notifikasi harus berupa angka."),
        ("ids.*.min", "Id notifikasi tidak valid."),
        ("all.accepted", "Nilai all harus true."),
        ("up_to.integer", "Batas notifikasi harus berupa angka."),
        ("up_to.min", "Batas notifikasi tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalParameterValidationRequest {
    pub id: i64,
    pub dosen_id: i64,
    pub course_id: i64,
}

impl FormRequest for PortalParameterValidationRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "id",
            &["required", "integer", "min:1", "digits_between:1,10"],
        ),
        ("dosen_id", &["required", "integer", "min:1"]),
        (
            "course_id",
            &["required", "integer", "min:1", "digits_between:1,10"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("id.required", "Class ID (parameter \"id\") is required"),
        ("id.integer", "Class ID must be a number"),
        ("id.min", "Class ID must be a valid positive number"),
        (
            "id.digits_between",
            "Class ID must be a positive number of at most 10 digits",
        ),
        (
            "dosen_id.required",
            "Lecturer ID (parameter \"dosen_id\") is required",
        ),
        ("dosen_id.integer", "Lecturer ID must be a number"),
        (
            "dosen_id.min",
            "Lecturer ID must be a valid positive number",
        ),
        (
            "course_id.required",
            "Course ID (parameter \"course_id\") is required",
        ),
        ("course_id.integer", "Course ID must be a number"),
        (
            "course_id.min",
            "Course ID must be a valid positive number. Example: course_id=8810 or course_id=8861",
        ),
        (
            "course_id.digits_between",
            "Course ID must be a positive number of at most 10 digits",
        ),
    ];
    const ATTRIBUTES: &'static [(&'static str, &'static str)] = &[
        ("id", "class identifier"),
        ("dosen_id", "lecturer identifier"),
        ("course_id", "course identifier"),
    ];
    fn error_body(errors: &FormErrors, context: &RequestContext<'_>) -> Value {
        parameter_error(errors, context)
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalPasswordChangeRequest {
    pub current_password: String,
    pub new_password: String,
    pub new_password_confirmation: String,
}

impl PortalPasswordChangeRequest {
    pub fn current_password(&self) -> &str {
        &self.current_password
    }

    pub fn new_password(&self) -> &str {
        &self.new_password
    }

    pub fn new_password_confirmation(&self) -> &str {
        &self.new_password_confirmation
    }
}

impl FormRequest for PortalPasswordChangeRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("current_password", &["required", "string", "max:255"]),
        (
            "new_password",
            &[
                "required",
                "string",
                "min:6",
                "max:255",
                "confirmed",
                "different:current_password",
            ],
        ),
        (
            "new_password_confirmation",
            &["required", "string", "max:255"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("current_password.required", "Password lama wajib diisi."),
        ("new_password.required", "Password baru wajib diisi."),
        ("new_password.min", "Password baru minimal 6 karakter."),
        (
            "new_password.confirmed",
            "Konfirmasi password baru tidak sesuai.",
        ),
        (
            "new_password.different",
            "Password baru harus berbeda dari password lama.",
        ),
        (
            "new_password_confirmation.required",
            "Konfirmasi password baru wajib diisi.",
        ),
    ];
    fn prepare(input: &mut Input, context: &RequestContext<'_>) {
        prepare_password(input, context);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalPushTokenRequest {
    pub token: String,
    pub platform: Option<String>,
}

impl PortalPushTokenRequest {
    pub fn push_token(&self) -> &str {
        &self.token
    }

    pub fn platform(&self) -> Option<&str> {
        self.platform.as_deref()
    }
}

impl FormRequest for PortalPushTokenRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "token",
            &[
                "required",
                "string",
                "max:255",
                "regex:^Expo(nent)?PushToken\\[[A-Za-z0-9_\\-]{8,200}\\]$",
            ],
        ),
        ("platform", &["nullable", "string", "in:ios,android,web"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("token.required", "Token push perangkat wajib diisi."),
        ("token.string", "Token push perangkat tidak valid."),
        ("token.max", "Token push perangkat tidak valid."),
        (
            "token.regex",
            "Token push harus berupa token Expo (ExponentPushToken[...]).",
        ),
        ("platform.in", "Platform harus ios, android, atau web."),
    ];
    fn include(path: &str, context: &RequestContext<'_>) -> bool {
        path != "platform" || context.method == Method::POST
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalRefreshRequest {
    pub domains: Vec<String>,
}

impl PortalRefreshRequest {
    pub fn domains(&self) -> Vec<String> {
        unique(&self.domains)
    }
}

impl FormRequest for PortalRefreshRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("domains", &["required", "array", "min:1"]),
        ("domains.*", &["required", "string", "in:@refreshable"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[];
    fn authorize(context: &RequestContext<'_>) -> bool {
        context.has_campus_session_token
    }
    fn error_body(errors: &FormErrors, _context: &RequestContext<'_>) -> Value {
        refresh_error(errors)
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalThesisSearchRequest {
    pub q: Option<String>,
    pub prodi: Option<String>,
    pub ta: Option<String>,
    pub pembimbing: Option<String>,
    pub sort: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub similar_to: Option<String>,
}

impl PortalThesisSearchRequest {
    pub fn filters(&self) -> Value {
        serde_json::json!({
        "q": trimmed(self.q.as_deref()),
        "prodi": trimmed(self.prodi.as_deref()),
        "ta": trimmed(self.ta.as_deref()),
        "pembimbing": trimmed(self.pembimbing.as_deref()),
        "sort": trimmed(self.sort.as_deref()),
        "page": self.page.unwrap_or(1),
        "per_page": self.per_page.unwrap_or(20),
        })
    }

    pub fn similar_to(&self) -> Option<&str> {
        trimmed(self.similar_to.as_deref())
    }
}

impl FormRequest for PortalThesisSearchRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("q", &["sometimes", "nullable", "string", "max:100"]),
        ("prodi", &["sometimes", "nullable", "string", "max:100"]),
        (
            "ta",
            &[
                "sometimes",
                "nullable",
                "string",
                "regex:^[0-9]{4}/[0-9]{4}$",
            ],
        ),
        (
            "pembimbing",
            &["sometimes", "nullable", "string", "max:150"],
        ),
        (
            "sort",
            &[
                "sometimes",
                "nullable",
                "string",
                "in:terbaru,judul,relevansi",
            ],
        ),
        ("page", &["sometimes", "integer", "min:1", "max:1000"]),
        ("per_page", &["sometimes", "integer", "min:10", "max:50"]),
        (
            "similar_to",
            &["sometimes", "nullable", "string", "max:200"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("q.string", "Kata kunci harus berupa teks."),
        ("q.max", "Kata kunci maksimal 100 karakter."),
        ("prodi.string", "Program studi harus berupa teks."),
        ("prodi.max", "Program studi maksimal 100 karakter."),
        ("ta.string", "Tahun akademik harus berupa teks."),
        (
            "ta.regex",
            "Tahun akademik harus berformat yyyy/yyyy, misalnya 2023/2024.",
        ),
        ("pembimbing.string", "Nama pembimbing harus berupa teks."),
        ("pembimbing.max", "Nama pembimbing maksimal 150 karakter."),
        ("sort.in", "Urutan harus terbaru, judul, atau relevansi."),
        ("page.integer", "Nomor halaman harus berupa angka."),
        ("page.min", "Nomor halaman minimal 1."),
        ("page.max", "Nomor halaman maksimal 1000."),
        ("per_page.integer", "Jumlah per halaman harus berupa angka."),
        ("per_page.min", "Jumlah per halaman minimal 10."),
        ("per_page.max", "Jumlah per halaman maksimal 50."),
        ("similar_to.string", "Rencana judul harus berupa teks."),
        ("similar_to.max", "Rencana judul maksimal 200 karakter."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalTokenLoginRequest {
    pub username: String,
    pub password: String,
    pub background_sync: Option<bool>,
    pub device_name: Option<String>,
}

impl FormRequest for PortalTokenLoginRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("username", &["required", "string", "max:255"]),
        ("password", &["required", "string", "max:255"]),
        ("background_sync", &["sometimes", "boolean"]),
        ("device_name", &["nullable", "string", "max:100"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("username.required", "Username dan password harus diisi"),
        ("password.required", "Username dan password harus diisi"),
        (
            "background_sync.boolean",
            "Pilihan sinkronisasi background tidak valid.",
        ),
        ("device_name.string", "Nama perangkat tidak valid."),
        ("device_name.max", "Nama perangkat maksimal 100 karakter."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct PortalTranscriptRequest {
    pub target_ipk: Option<f64>,
    pub next_sks: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub struct TranscriptSimulation {
    pub target_ipk: f64,
    pub next_sks: i64,
}

impl PortalTranscriptRequest {
    pub fn simulation(&self) -> Option<TranscriptSimulation> {
        Some(TranscriptSimulation {
            target_ipk: self.target_ipk?,
            next_sks: self.next_sks?,
        })
    }
}

impl FormRequest for PortalTranscriptRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "target_ipk",
            &[
                "nullable",
                "numeric",
                "between:0,4",
                "required_with:next_sks",
            ],
        ),
        (
            "next_sks",
            &[
                "nullable",
                "integer",
                "between:1,24",
                "required_with:target_ipk",
            ],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("target_ipk.numeric", "Target IPK harus berupa angka."),
        ("target_ipk.between", "Target IPK harus di antara 0 dan 4."),
        (
            "target_ipk.required_with",
            "Target IPK wajib diisi bersama rencana SKS.",
        ),
        ("next_sks.integer", "Rencana SKS harus berupa angka bulat."),
        ("next_sks.between", "Rencana SKS harus di antara 1 dan 24."),
        (
            "next_sks.required_with",
            "Rencana SKS wajib diisi bersama target IPK.",
        ),
    ];
}

use super::{FormErrors, FormRequest, Input, RequestContext, Uploads, hooks::*};
use crate::{models::NotebookAiSetting, notebook::persistence::ai::AiSettings};
use laravel::{http::UploadedFile, validation::Sometimes};

#[laravel::input]
#[validate(form = "default")]
pub struct AddNotebookMeetingRequest {
    pub meeting_id: String,
    pub courses_id: String,
}

impl AddNotebookMeetingRequest {
    pub fn meeting_params(&self) -> [(&'static str, &str); 2] {
        [
            ("meeting_id", &self.meeting_id),
            ("courses_id", &self.courses_id),
        ]
    }
}

impl FormRequest for AddNotebookMeetingRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "meeting_id",
            &["required", "string", "max:64", "regex:^[0-9]+$"],
        ),
        (
            "courses_id",
            &["required", "string", "max:64", "regex:^[0-9]+$"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("meeting_id.required", "Pertemuan belum dipilih."),
        ("meeting_id.regex", "Id pertemuan tidak valid."),
        ("meeting_id.max", "Id pertemuan tidak valid."),
        (
            "courses_id.required",
            "Mata kuliah pertemuan ini tidak diketahui.",
        ),
        ("courses_id.regex", "Id mata kuliah tidak valid."),
        ("courses_id.max", "Id mata kuliah tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct AskNotebookRequest {
    pub question: String,
    pub source_ids: Option<Vec<i64>>,
    pub mode: Option<String>,
}

impl AskNotebookRequest {
    pub fn question(&self) -> &str {
        self.question.trim()
    }

    pub fn source_ids(&self) -> Vec<i64> {
        unique(self.source_ids.as_deref().unwrap_or_default())
    }

    pub fn mode(&self) -> &str {
        match self.mode.as_deref() {
            Some(mode @ ("answer" | "tutor" | "ringkas")) => mode,
            _ => "answer",
        }
    }
}

impl FormRequest for AskNotebookRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("question", &["required", "string", "min:2", "max:2000"]),
        (
            "source_ids",
            &["sometimes", "nullable", "array", "max:@sources"],
        ),
        ("source_ids.*", &["integer", "min:1"]),
        (
            "mode",
            &["sometimes", "nullable", "string", "in:answer,tutor,ringkas"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("question.required", "Tulis pertanyaanmu dulu."),
        ("question.string", "Pertanyaan tidak valid."),
        ("question.min", "Pertanyaan terlalu pendek."),
        ("question.max", "Pertanyaan maksimal 2.000 karakter."),
        ("source_ids.array", "Daftar sumber tidak valid."),
        ("source_ids.max", "Terlalu banyak sumber dipilih."),
        ("source_ids.*.integer", "Id sumber harus berupa angka."),
        ("source_ids.*.min", "Id sumber tidak valid."),
        ("mode.string", "Mode jawaban tidak valid."),
        (
            "mode.in",
            "Mode jawaban tidak dikenal. Pilih jawab langsung, mode tutor, atau ringkas.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct FeedbackNotebookRequest {
    pub prompt: String,
    pub answer: String,
    pub mode: String,
    pub source_ids: Option<Vec<i64>>,
}

impl FeedbackNotebookRequest {
    pub fn prompt(&self) -> &str {
        self.prompt.trim()
    }

    pub fn answer(&self) -> &str {
        self.answer.trim()
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn source_ids(&self) -> Vec<i64> {
        unique(self.source_ids.as_deref().unwrap_or_default())
    }
}

impl FormRequest for FeedbackNotebookRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("prompt", &["required", "string", "min:2", "max:1500"]),
        ("answer", &["required", "string", "min:20", "max:6000"]),
        (
            "mode",
            &[
                "required",
                "string",
                "in:practice_answer,explain_concept,outline_check",
            ],
        ),
        (
            "source_ids",
            &["sometimes", "nullable", "array", "max:@sources"],
        ),
        ("source_ids.*", &["integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "prompt.required",
            "Soal atau konsep yang dijawab belum ada.",
        ),
        ("prompt.string", "Soal tidak valid."),
        ("prompt.min", "Soal terlalu pendek."),
        ("prompt.max", "Soal maksimal 1.500 karakter."),
        ("answer.required", "Tulis jawabanmu dulu."),
        ("answer.string", "Jawaban tidak valid."),
        (
            "answer.min",
            "Jawabanmu terlalu pendek untuk dinilai. Tulis minimal 20 karakter.",
        ),
        ("answer.max", "Jawaban maksimal 6.000 karakter."),
        ("mode.required", "Pilih jenis umpan balik."),
        ("mode.string", "Jenis umpan balik tidak valid."),
        ("mode.in", "Jenis umpan balik tidak dikenal."),
        ("source_ids.array", "Daftar sumber tidak valid."),
        ("source_ids.max", "Terlalu banyak sumber dipilih."),
        ("source_ids.*.integer", "Id sumber harus berupa angka."),
        ("source_ids.*.min", "Id sumber tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct ImportNotebookReviewCardsRequest {
    pub only_missed: Option<bool>,
}

impl ImportNotebookReviewCardsRequest {
    pub fn only_missed(&self) -> bool {
        self.only_missed.unwrap_or_default()
    }
}

impl FormRequest for ImportNotebookReviewCardsRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("only_missed", &["sometimes", "boolean"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[(
        "only_missed.boolean",
        "Nilai only_missed harus true atau false.",
    )];
}

#[laravel::input]
#[validate(form = "default")]
pub struct NotebookAiConsentGrantRequest {
    pub accept: bool,
    pub consent_key: Option<String>,
}

impl NotebookAiConsentGrantRequest {
    pub fn shown_consent_key(&self) -> Option<&str> {
        self.consent_key.as_deref().filter(|key| !key.is_empty())
    }
}

impl FormRequest for NotebookAiConsentGrantRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("accept", &["required", "accepted"]),
        (
            "consent_key",
            &["sometimes", "nullable", "string", "max:255"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "accept.required",
            "Centang persetujuan dulu sebelum mengaktifkan AI Notebook.",
        ),
        (
            "accept.accepted",
            "Centang persetujuan dulu sebelum mengaktifkan AI Notebook.",
        ),
        (
            "consent_key.string",
            "Data persetujuan tidak valid. Muat ulang halaman, lalu coba lagi.",
        ),
        (
            "consent_key.max",
            "Data persetujuan tidak valid. Muat ulang halaman, lalu coba lagi.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct NotebookReviewQueueRequest {
    pub limit: Option<i64>,
}

impl NotebookReviewQueueRequest {
    pub fn limit(&self) -> i64 {
        self.limit.unwrap_or(50)
    }
}

impl FormRequest for NotebookReviewQueueRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("limit", &["nullable", "integer", "min:1", "max:100"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("limit.integer", "Jumlah kartu harus berupa angka."),
        ("limit.min", "Jumlah kartu paling sedikit 1."),
        ("limit.max", "Jumlah kartu paling banyak 100."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct NotebookSourceChunksRequest {
    pub around: Option<i64>,
    pub message: Option<i64>,
    pub n: Option<i64>,
}

impl NotebookSourceChunksRequest {
    pub fn around(&self) -> Option<i64> {
        self.around
    }

    pub fn cited_message_id(&self) -> Option<i64> {
        self.message
    }

    pub fn citation_number(&self) -> Option<i64> {
        self.n
    }
}

impl FormRequest for NotebookSourceChunksRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("around", &["nullable", "integer", "min:0", "max:1000000"]),
        (
            "message",
            &["nullable", "integer", "min:1", "required_with:n"],
        ),
        (
            "n",
            &[
                "nullable",
                "integer",
                "min:1",
                "max:9999",
                "required_with:message",
            ],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("around.integer", "Posisi potongan harus berupa angka."),
        ("around.min", "Posisi potongan tidak valid."),
        ("around.max", "Posisi potongan tidak valid."),
        ("message.integer", "Id pesan harus berupa angka."),
        ("message.min", "Id pesan tidak valid."),
        (
            "message.required_with",
            "Kirim id pesan bersama nomor rujukannya.",
        ),
        ("n.integer", "Nomor rujukan harus berupa angka."),
        ("n.min", "Nomor rujukan tidak valid."),
        ("n.max", "Nomor rujukan tidak valid."),
        (
            "n.required_with",
            "Kirim nomor rujukan bersama id pesannya.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct NotebookStudioRequest {
    pub kind: String,
    pub source_ids: Option<Vec<i64>>,
    pub focus: Option<String>,
    pub options: Option<NotebookStudioOptions>,
    pub practice: Option<NotebookStudioPractice>,
}

impl NotebookStudioRequest {
    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn source_ids(&self) -> Vec<i64> {
        unique(self.source_ids.as_deref().unwrap_or_default())
    }

    pub fn focus(&self) -> Option<&str> {
        trimmed(self.focus.as_deref())
    }

    pub fn options(&self) -> NotebookStudioOptions {
        NotebookStudioOptions {
            count: self.options.as_ref().and_then(|options| options.count),
            difficulty: self
                .options
                .as_ref()
                .and_then(|options| options.difficulty.clone()),
        }
    }

    pub fn practice(&self) -> Option<NotebookStudioPractice> {
        let practice = self.practice.as_ref()?;
        Some(NotebookStudioPractice {
            message_id: Some(practice.message_id.unwrap_or_default()),
            missed: Some(unique(practice.missed.as_deref().unwrap_or_default())),
        })
    }
}

impl FormRequest for NotebookStudioRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "kind",
            &[
                "required",
                "string",
                "in:summary,study_guide,assignment_plan,faq,glossary,quiz,flashcards,mind_map",
            ],
        ),
        (
            "source_ids",
            &["sometimes", "nullable", "array", "max:@sources"],
        ),
        ("source_ids.*", &["integer", "min:1"]),
        ("focus", &["sometimes", "nullable", "string", "max:1500"]),
        (
            "options",
            &[
                "sometimes",
                "nullable",
                "array:count,difficulty",
                "prohibited_unless:kind,quiz,flashcards",
            ],
        ),
        (
            "options.count",
            &["sometimes", "nullable", "integer", "min:5", "max:@practice"],
        ),
        (
            "options.difficulty",
            &["sometimes", "nullable", "string", "in:campuran,dasar,sulit"],
        ),
        (
            "practice",
            &[
                "sometimes",
                "nullable",
                "array:message_id,missed",
                "prohibited_unless:kind,quiz",
            ],
        ),
        (
            "practice.message_id",
            &["required_with:practice", "integer", "min:1"],
        ),
        (
            "practice.missed",
            &["required_with:practice", "array", "min:1", "max:30"],
        ),
        ("practice.missed.*", &["integer", "min:0", "distinct"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("kind.required", "Pilih jenis hasil yang ingin dibuat."),
        ("kind.string", "Jenis hasil tidak valid."),
        ("kind.in", "Jenis hasil tidak dikenal."),
        ("source_ids.array", "Daftar sumber tidak valid."),
        ("source_ids.max", "Terlalu banyak sumber dipilih."),
        ("source_ids.*.integer", "Id sumber harus berupa angka."),
        ("source_ids.*.min", "Id sumber tidak valid."),
        ("focus.string", "Fokus tugas tidak valid."),
        ("focus.max", "Fokus tugas maksimal 1.500 karakter."),
        ("options.array", "Pilihan latihan tidak valid."),
        (
            "options.prohibited_unless",
            "Jumlah dan tingkat kesulitan hanya untuk kuis dan flashcard.",
        ),
        ("options.count.integer", "Jumlah soal harus berupa angka."),
        ("options.count.min", "Jumlah paling sedikit 5."),
        (
            "options.count.max",
            "Jumlah paling banyak :practice_limit untuk :studio_kind.",
        ),
        (
            "options.difficulty.string",
            "Tingkat kesulitan tidak valid.",
        ),
        (
            "options.difficulty.in",
            "Tingkat kesulitan tidak dikenal. Pilih campuran, dasar, atau sulit.",
        ),
        (
            "practice.array",
            "Latihan dari soal yang salah tidak valid.",
        ),
        (
            "practice.prohibited_unless",
            "Latihan dari soal yang salah selalu berupa kuis.",
        ),
        (
            "practice.message_id.required_with",
            "Pilih kuis asal latihannya.",
        ),
        ("practice.message_id.integer", "Id kuis asal tidak valid."),
        ("practice.message_id.min", "Id kuis asal tidak valid."),
        (
            "practice.missed.required_with",
            "Pilih soal yang salah dulu.",
        ),
        (
            "practice.missed.array",
            "Daftar soal yang salah tidak valid.",
        ),
        ("practice.missed.min", "Pilih soal yang salah dulu."),
        (
            "practice.missed.max",
            "Terlalu banyak soal yang salah dipilih.",
        ),
        (
            "practice.missed.*.integer",
            "Nomor soal harus berupa angka.",
        ),
        ("practice.missed.*.min", "Nomor soal tidak valid."),
        (
            "practice.missed.*.distinct",
            "Nomor soal tidak boleh berulang.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct ReviewNotebookCardRequest {
    pub grade: String,
}

impl ReviewNotebookCardRequest {
    pub fn grade(&self) -> &str {
        &self.grade
    }
}

impl FormRequest for ReviewNotebookCardRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] =
        &[("grade", &["required", "string", "in:lagi,sulit,bisa,mudah"])];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "grade.required",
            "Pilih seberapa ingat kamu dengan kartu ini.",
        ),
        ("grade.string", "Pilihan tidak valid."),
        ("grade.in", "Pilih lagi, sulit, bisa, atau mudah."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct StoreCourseNotebookRequest {
    pub course_key: String,
}

impl StoreCourseNotebookRequest {
    pub fn course_key(&self) -> &str {
        &self.course_key
    }
}

impl FormRequest for StoreCourseNotebookRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[(
        "course_key",
        &["required", "string", "max:64", "regex:^[0-9]+$"],
    )];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("course_key.required", "Mata kuliah belum dipilih."),
        ("course_key.string", "Mata kuliah tidak valid."),
        ("course_key.max", "Mata kuliah tidak valid."),
        ("course_key.regex", "Mata kuliah tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct StoreNotebookNoteRequest {
    pub content: Option<String>,
    pub from_message_id: Option<i64>,
}

impl StoreNotebookNoteRequest {
    pub fn content(&self) -> Option<&str> {
        self.content.as_deref()
    }

    pub fn from_message_id(&self) -> Option<i64> {
        self.from_message_id
    }
}

impl FormRequest for StoreNotebookNoteRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("content", &["nullable", "string", "max:10000"]),
        ("from_message_id", &["nullable", "integer", "min:1"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("content.string", "Isi catatan tidak valid."),
        ("content.max", "Catatan maksimal 10.000 karakter."),
        ("from_message_id.integer", "Pesan yang disalin tidak valid."),
        ("from_message_id.min", "Pesan yang disalin tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct StoreNotebookRequest {
    pub title: String,
    pub course_key: Option<String>,
}

impl FormRequest for StoreNotebookRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("title", &["required", "string", "max:120"]),
        ("course_key", &["sometimes", "nullable", "string", "max:64"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("title.required", "Beri judul notebook."),
        ("title.string", "Judul notebook tidak valid."),
        ("title.max", "Judul notebook maksimal 120 karakter."),
        ("course_key.string", "Mata kuliah tidak valid."),
        ("course_key.max", "Mata kuliah tidak valid."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct StoreNotebookSourceRequest {
    pub r#type: String,
    pub archived_file_ids: Option<Vec<i64>>,
    pub file: Option<UploadedFile>,
    pub title: Option<String>,
    pub content: Option<String>,
}

impl StoreNotebookSourceRequest {
    pub fn archived_file_ids(&self) -> Vec<i64> {
        unique(self.archived_file_ids.as_deref().unwrap_or_default())
    }
}

impl FormRequest for StoreNotebookSourceRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        ("type", &["required", "in:archived_file,upload,text"]),
        (
            "archived_file_ids",
            &["required_if:type,archived_file", "array", "min:1", "max:30"],
        ),
        ("archived_file_ids.*", &["integer", "min:1"]),
        (
            "file",
            &[
                "required_if:type,upload",
                "file",
                "max:@upload",
                "mimes:@upload_mimes",
            ],
        ),
        (
            "title",
            &["required_if:type,text", "nullable", "string", "max:120"],
        ),
        (
            "content",
            &["required_if:type,text", "nullable", "string", "max:@text"],
        ),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("type.required", "Pilih jenis sumber."),
        ("type.in", "Jenis sumber tidak dikenal."),
        (
            "archived_file_ids.required_if",
            "Pilih minimal satu berkas materi.",
        ),
        ("archived_file_ids.array", "Daftar berkas tidak valid."),
        ("archived_file_ids.min", "Pilih minimal satu berkas materi."),
        ("archived_file_ids.max", "Maksimal 30 berkas sekaligus."),
        (
            "archived_file_ids.*.integer",
            "Id berkas harus berupa angka.",
        ),
        ("archived_file_ids.*.min", "Id berkas tidak valid."),
        ("file.required_if", "Pilih berkas yang ingin diunggah."),
        ("file.file", "Berkas gagal diunggah."),
        ("file.max", "Ukuran berkas maksimal :upload_mb MB."),
        (
            "file.mimes",
            "Format berkas harus PDF, DOCX, PPTX, TXT, MD, PNG, atau JPG.",
        ),
        ("title.required_if", "Beri judul catatan."),
        ("title.max", "Judul catatan maksimal 120 karakter."),
        ("content.required_if", "Isi catatan masih kosong."),
        ("content.max", "Catatan terlalu panjang."),
    ];
    fn after(
        input: &Input,
        uploads: &Uploads,
        context: &RequestContext<'_>,
        errors: &mut FormErrors,
    ) {
        after_source_upload(input, uploads, context, errors);
    }
    fn attach(&mut self, uploads: &Uploads) {
        self.file = uploads.get("file").cloned();
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct UpdateNotebookAiSettingsRequest {
    pub provider: Sometimes<Option<String>>,
    pub gemini_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub openai_base_url: Sometimes<Option<String>>,
    pub openai_model: Sometimes<Option<String>>,
    pub clear_gemini_api_key: Option<bool>,
    pub clear_anthropic_api_key: Option<bool>,
    pub clear_openai_api_key: Option<bool>,
}

impl UpdateNotebookAiSettingsRequest {
    pub fn attributes_for(&self, saved: Option<&NotebookAiSetting>) -> AiSettings {
        fn field(patch: &Sometimes<Option<String>>, existing: Option<&str>) -> Option<String> {
            patch
                .present()
                .map_or(existing, |value| trimmed(value.as_deref()))
                .map(str::to_owned)
        }
        fn api_key(
            clear: Option<bool>,
            patch: Option<&str>,
            existing: Option<&str>,
        ) -> Option<String> {
            (!clear.unwrap_or_default())
                .then(|| trimmed(patch).or_else(|| existing.filter(|key| !key.trim().is_empty())))
                .flatten()
                .map(str::to_owned)
        }
        AiSettings {
            provider: field(
                &self.provider,
                saved.and_then(|value| value.provider.as_deref()),
            ),
            openai_base_url: field(
                &self.openai_base_url,
                saved.and_then(|value| value.openai_base_url.as_deref()),
            ),
            openai_model: field(
                &self.openai_model,
                saved.and_then(|value| value.openai_model.as_deref()),
            ),
            gemini_api_key: api_key(
                self.clear_gemini_api_key,
                self.gemini_api_key.as_deref(),
                saved
                    .and_then(|value| value.gemini_api_key.as_ref())
                    .map(AsRef::<str>::as_ref),
            ),
            anthropic_api_key: api_key(
                self.clear_anthropic_api_key,
                self.anthropic_api_key.as_deref(),
                saved
                    .and_then(|value| value.anthropic_api_key.as_ref())
                    .map(AsRef::<str>::as_ref),
            ),
            openai_api_key: api_key(
                self.clear_openai_api_key,
                self.openai_api_key.as_deref(),
                saved
                    .and_then(|value| value.openai_api_key.as_ref())
                    .map(AsRef::<str>::as_ref),
            ),
        }
    }
}

impl FormRequest for UpdateNotebookAiSettingsRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "provider",
            &[
                "sometimes",
                "nullable",
                "string",
                "in:gemini,anthropic,openai",
            ],
        ),
        (
            "gemini_api_key",
            &[
                "sometimes",
                "nullable",
                "string",
                "max:512",
                "regex:^[^\\x09-\\x0D\\x20]+$",
            ],
        ),
        (
            "anthropic_api_key",
            &[
                "sometimes",
                "nullable",
                "string",
                "max:512",
                "regex:^[^\\x09-\\x0D\\x20]+$",
            ],
        ),
        (
            "openai_api_key",
            &[
                "sometimes",
                "nullable",
                "string",
                "max:512",
                "regex:^[^\\x09-\\x0D\\x20]+$",
            ],
        ),
        (
            "openai_base_url",
            &[
                "sometimes",
                "nullable",
                "string",
                "max:2048",
                "url:https",
                "public_endpoint",
            ],
        ),
        (
            "openai_model",
            &[
                "sometimes",
                "nullable",
                "string",
                "max:255",
                "regex:^[^\\x09-\\x0D\\x20]+$",
            ],
        ),
        ("clear_gemini_api_key", &["sometimes", "boolean"]),
        ("clear_anthropic_api_key", &["sometimes", "boolean"]),
        ("clear_openai_api_key", &["sometimes", "boolean"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        (
            "provider.in",
            "Pilih penyedia AI yang tersedia: Google Gemini, Anthropic Claude, atau OpenAI-compatible.",
        ),
        ("*.max", "Isian ini terlalu panjang."),
        ("*_api_key.regex", "API key tidak boleh berisi spasi."),
        ("*_api_key.string", "API key tidak valid."),
        (
            "openai_base_url.url",
            "Alamat layanan harus berupa URL HTTPS, mis. https://api.openai.com/v1.",
        ),
        ("openai_model.regex", "Nama model tidak boleh berisi spasi."),
        ("clear_*.boolean", "Pilihan hapus kunci tidak valid."),
    ];
    fn after(
        input: &Input,
        uploads: &Uploads,
        context: &RequestContext<'_>,
        errors: &mut FormErrors,
    ) {
        after_ai_settings(input, uploads, context, errors);
    }
}

#[laravel::input]
#[validate(form = "default")]
pub struct UpdateNotebookMessageRequest {
    pub pinned: Option<bool>,
    pub content: Sometimes<Option<String>>,
    pub practice: Option<NotebookMessagePractice>,
}

impl UpdateNotebookMessageRequest {
    pub fn has_pinned(&self) -> bool {
        self.pinned.is_some()
    }

    pub fn has_content(&self) -> bool {
        !self.content.is_missing()
    }

    pub fn content(&self) -> &str {
        self.content
            .present()
            .and_then(Option::as_deref)
            .unwrap_or_default()
    }

    pub fn practice(&self) -> Option<&NotebookMessagePractice> {
        self.practice.as_ref()
    }
}

impl FormRequest for UpdateNotebookMessageRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "pinned",
            &["required_if_absent:practice,content", "boolean"],
        ),
        (
            "content",
            &["sometimes", "present", "nullable", "string", "max:10000"],
        ),
        (
            "practice",
            &[
                "sometimes",
                "required",
                "array:score,total,missed,choices,flagged",
            ],
        ),
        ("practice.choices", &["sometimes", "array", "max:30"]),
        (
            "practice.choices.*",
            &["nullable", "integer", "min:0", "max:9"],
        ),
        (
            "practice.score",
            &[
                "exclude_without:practice",
                "exclude_with:practice.choices",
                "required_without:practice.choices",
                "integer",
                "min:0",
                "max:30",
                "lte:practice.total",
            ],
        ),
        (
            "practice.total",
            &[
                "exclude_without:practice",
                "exclude_with:practice.choices",
                "required_without:practice.choices",
                "integer",
                "min:0",
                "max:30",
            ],
        ),
        (
            "practice.missed",
            &[
                "exclude_with:practice.choices",
                "sometimes",
                "array",
                "max:30",
            ],
        ),
        ("practice.missed.*", &["integer", "min:0", "distinct"]),
        ("practice.flagged", &["sometimes", "array", "max:30"]),
        ("practice.flagged.*", &["integer", "min:0", "distinct"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("pinned.required", "Pilih simpan atau lepas dari catatan."),
        ("content.string", "Isi catatan tidak valid."),
        ("content.max", "Catatan maksimal 10.000 karakter."),
        ("pinned.boolean", "Nilai pinned harus true atau false."),
        ("practice.required", "Hasil latihan tidak boleh kosong."),
        ("practice.array", "Hasil latihan tidak valid."),
        ("practice.choices.array", "Pilihan jawaban tidak valid."),
        ("practice.choices.max", "Terlalu banyak pilihan jawaban."),
        (
            "practice.choices.*.integer",
            "Pilihan jawaban harus berupa angka.",
        ),
        ("practice.choices.*.min", "Pilihan jawaban tidak valid."),
        ("practice.choices.*.max", "Pilihan jawaban tidak valid."),
        (
            "practice.score.required_without",
            "Kirim skor latihan atau pilihan jawabannya.",
        ),
        ("practice.score.integer", "Skor harus berupa angka."),
        ("practice.score.min", "Skor tidak valid."),
        ("practice.score.max", "Skor tidak valid."),
        (
            "practice.score.lte",
            "Skor tidak boleh melebihi jumlah soal.",
        ),
        (
            "practice.total.required_without",
            "Kirim jumlah soal latihan.",
        ),
        ("practice.total.integer", "Jumlah soal harus berupa angka."),
        ("practice.total.min", "Jumlah soal tidak valid."),
        ("practice.total.max", "Jumlah soal tidak valid."),
        (
            "practice.missed.array",
            "Daftar soal yang salah tidak valid.",
        ),
        (
            "practice.missed.max",
            "Daftar soal yang salah terlalu panjang.",
        ),
        (
            "practice.missed.*.integer",
            "Nomor soal harus berupa angka.",
        ),
        ("practice.missed.*.min", "Nomor soal tidak valid."),
        (
            "practice.missed.*.distinct",
            "Nomor soal tidak boleh berulang.",
        ),
        (
            "practice.flagged.array",
            "Daftar soal yang ditandai tidak valid.",
        ),
        (
            "practice.flagged.max",
            "Daftar soal yang ditandai terlalu panjang.",
        ),
        (
            "practice.flagged.*.integer",
            "Nomor soal harus berupa angka.",
        ),
        ("practice.flagged.*.min", "Nomor soal tidak valid."),
        (
            "practice.flagged.*.distinct",
            "Nomor soal tidak boleh berulang.",
        ),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct UpdateNotebookRequest {
    pub title: Option<String>,
    pub context_source_ids: Sometimes<Option<Vec<i64>>>,
}

impl UpdateNotebookRequest {
    pub fn has_title(&self) -> bool {
        self.title.is_some()
    }

    pub fn has_context_source_ids(&self) -> bool {
        !self.context_source_ids.is_missing()
    }

    pub fn context_source_ids(&self) -> Option<&[i64]> {
        self.context_source_ids.present().and_then(Option::as_deref)
    }
}

impl FormRequest for UpdateNotebookRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "title",
            &["required_if_absent:context_source_ids", "string", "max:120"],
        ),
        (
            "context_source_ids",
            &["sometimes", "present", "nullable", "array", "max:200"],
        ),
        ("context_source_ids.*", &["integer", "min:1", "distinct"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("title.required", "Beri judul notebook."),
        ("context_source_ids.array", "Pilihan sumber tidak valid."),
        ("context_source_ids.max", "Terlalu banyak sumber dipilih."),
        (
            "context_source_ids.*.integer",
            "Id sumber harus berupa angka.",
        ),
        ("context_source_ids.*.min", "Id sumber tidak valid."),
        (
            "context_source_ids.*.distinct",
            "Id sumber tidak boleh berulang.",
        ),
        ("title.string", "Judul notebook tidak valid."),
        ("title.max", "Judul notebook maksimal 120 karakter."),
    ];
}

#[laravel::input]
#[validate(form = "default")]
pub struct UpdateNotebookReviewCardRequest {
    pub front: Option<String>,
    pub back: Option<String>,
    pub suspended: Option<bool>,
}

impl UpdateNotebookReviewCardRequest {
    pub fn changes(&self) -> Input {
        let mut changes = Input::new();
        if let Some(front) = &self.front {
            changes.insert("front".into(), front.trim().into());
        }
        if let Some(back) = &self.back {
            changes.insert("back".into(), back.trim().into());
        }
        if let Some(suspended) = self.suspended {
            changes.insert("suspended".into(), suspended.into());
        }
        changes
    }
}

impl FormRequest for UpdateNotebookReviewCardRequest {
    const RULES: &'static [(&'static str, &'static [&'static str])] = &[
        (
            "front",
            &["required_if_absent:back,suspended", "string", "max:2000"],
        ),
        ("back", &["sometimes", "required", "string", "max:2000"]),
        ("suspended", &["sometimes", "boolean"]),
    ];
    const MESSAGES: &'static [(&'static str, &'static str)] = &[
        ("front.required", "Kirim isi kartu atau status tahannya."),
        ("front.string", "Sisi depan tidak valid."),
        ("front.max", "Sisi depan maksimal 2.000 karakter."),
        ("back.required", "Sisi belakang tidak boleh kosong."),
        ("back.string", "Sisi belakang tidak valid."),
        ("back.max", "Sisi belakang maksimal 2.000 karakter."),
        (
            "suspended.boolean",
            "Nilai suspended harus true atau false.",
        ),
    ];
}

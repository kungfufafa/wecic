use std::collections::BTreeMap;

use laravel::config::Env;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct PortalConfig {
    pub base_url: String,
    pub login_url: String,
    pub login_action: String,
    pub student_credit_url: String,
    pub request_timeout: u64,
    pub request_delay: u64,
    pub session_prefix: String,
    pub auto_relogin: bool,
    pub session_refresh_interval: u64,
    pub session_idle_timeout: u64,
    pub session_activity_touch_interval: u64,
    pub cache: PortalCacheConfig,
    pub sync: PortalSyncConfig,
    pub academic: PortalAcademicConfig,
    pub skkm: PortalSkkmConfig,
    pub thesis: PortalThesisConfig,
    pub library: PortalLibraryConfig,
    pub actions: PortalActionsConfig,
    pub datasets: BTreeMap<String, PortalDatasetConfig>,
    pub scraping: PortalScrapingConfig,
    pub security: PortalSecurityConfig,
    pub endpoints: BTreeMap<String, PortalEndpointConfig>,
    pub notifications: PortalNotificationsConfig,
    pub mobile: PortalMobileConfig,
    pub archive: PortalArchiveConfig,
    pub outbox: PortalOutboxConfig,
    pub background_sync: PortalBackgroundSyncConfig,
    pub realtime: PortalRealtimeConfig,
    pub demo: bool,
    pub reviewer: PortalReviewerConfig,
    pub maintainers: Vec<String>,
    pub debug: PortalDebugConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalCacheConfig {
    pub resources: BTreeMap<String, u64>,
    pub default_ttl: u64,
    pub php: Option<PortalPhpCacheConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalPhpCacheConfig {
    pub prefix: String,
    pub store: PortalPhpCacheStore,
    pub session_prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalPhpCacheStore {
    Database {
        table: String,
        connection: Option<String>,
    },
    Redis {
        connection: String,
        url: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalSyncConfig {
    pub lock_ttl: u64,
    pub lock_wait: u64,
    pub force_cooldown: u64,
    pub failure_backoff: u64,
    pub build_failure_backoff: u64,
    pub snapshot_retention: u64,
    pub bulk_request_delay: u64,
    pub warmup_datasets: Vec<String>,
    pub warmup_delay: u64,
    pub keepalive_warmup: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalAcademicConfig {
    pub target_sks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalSkkmConfig {
    pub required_points: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortalThesisConfig {
    pub default_thresholds: PortalThesisThresholdsConfig,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortalThesisThresholdsConfig {
    pub min_sks: BTreeMap<String, u32>,
    pub min_ipk: f64,
    pub max_d: u32,
    pub allow_e: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalLibraryConfig {
    pub fallback_links: Vec<PortalLibraryLinkConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalLibraryLinkConfig {
    pub title: String,
    pub url: Option<String>,
    pub internal_route: Option<String>,
    pub requires_account: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalActionsConfig {
    pub ledger_ttl: u64,
    pub upload_time_limit: u64,
    pub upload_request_timeout: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortalDatasetConfig {
    pub fresh_for: u64,
    pub parameterized: bool,
    pub cache_keys: Vec<String>,
    pub sync_keys: Vec<String>,
    pub detail_lookup_pages: Option<u32>,
    pub archive: Option<Value>,
    pub notify: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalScrapingConfig {
    pub max_retries: u32,
    pub retry_delay: u64,
    pub web_request_timeout: u64,
    pub user_agent: String,
    pub secure_dns_url: String,
    pub download_timeout: u64,
    pub download_read_timeout: u64,
    pub download_max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalSecurityConfig {
    pub login_rate_limit_attempts: u32,
    pub login_rate_limit_decay: u64,
    pub login_failure_attempts_per_ip: u32,
    pub action_rate_limit_attempts: u32,
    pub action_rate_limit_decay: u64,
    pub read_rate_limit_attempts: u32,
    pub channel_auth_rate_limit_attempts: u32,
    pub trusted_proxies: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalEndpointConfig {
    pub method: String,
    pub url: String,
    pub default_query: BTreeMap<String, String>,
    pub description: String,
    pub category: String,
    pub priority: String,
    pub requires_session: bool,
    pub required_params: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalNotificationsConfig {
    pub baseline_retention: u64,
    pub retention_days: u32,
    pub max_per_sync: usize,
    pub max_baseline_records: usize,
    pub page_size: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalMobileConfig {
    pub token_retention_days: u32,
    pub push_token_retention_days: u32,
    pub away_reminders: bool,
    pub away_reminder_max_data_age: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalArchiveConfig {
    pub enabled: bool,
    pub max_versions: usize,
    pub volatile_keys: Vec<String>,
    pub offline_login: bool,
    pub offline_login_days: u32,
    pub offline_resume: bool,
    pub offline_resume_interval: u64,
    pub offline_resume_max_interval: u64,
    pub files: PortalArchiveFilesConfig,
    pub owner_key: Option<String>,
    pub previous_owner_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalArchiveFilesConfig {
    pub enabled: bool,
    pub disk: String,
    pub max_file_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalOutboxConfig {
    pub enabled: bool,
    pub retention_days: u32,
    pub flush_start_budget: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalBackgroundSyncConfig {
    pub enabled: bool,
    pub interval: u64,
    pub credential_days: u32,
    pub batch_size: usize,
    pub datasets: Vec<String>,
    pub courses: PortalBackgroundSyncCoursesConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalBackgroundSyncCoursesConfig {
    pub enabled: bool,
    pub interval: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalRealtimeConfig {
    pub notifications: PortalRealtimeNotificationsConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalRealtimeNotificationsConfig {
    pub scan_lock_ttl: u64,
    pub scan_interval: u64,
    pub follow_up_resync_after: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalReviewerConfig {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalDebugConfig {
    pub record_action_responses: bool,
    pub allow_in_production: bool,
    pub capture_path: String,
}

fn non_empty(env: &Env, key: &str) -> Option<String> {
    env.get::<String>(key)
        .filter(|value| !value.trim().is_empty())
}

fn csv_list(env: &Env, key: &str) -> Vec<String> {
    env.get::<String>(key)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn query_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn endpoint(
    method: &str,
    url: impl Into<String>,
    default_query: &[(&str, &str)],
    description: &str,
    category: &str,
    priority: &str,
    requires_session: bool,
    required_params: &[&str],
) -> PortalEndpointConfig {
    PortalEndpointConfig {
        method: method.to_string(),
        url: url.into(),
        default_query: query_map(default_query),
        description: description.to_string(),
        category: category.to_string(),
        priority: priority.to_string(),
        requires_session,
        required_params: strings(required_params),
    }
}

struct PortalUrls {
    base_url: String,
    mahasiswa_base: String,
    sipandai_base: String,
    sipandai_views_base: String,
    login_page: String,
    login_action: String,
    logout: String,
    dashboard: String,
    profile: String,
    password: String,
    password_action: String,
    student_course: String,
    student_credit: String,
    student_finance: String,
    sipandai_dashboard: String,
    sipandai_logout: String,
    class_detail: String,
    sipandai_assignment: String,
    sipandai_attendance: String,
    discussion: String,
    assignment_submit: String,
    attendance_submit: String,
    assignment_delete: String,
}

impl PortalUrls {
    fn from_env(env: &Env) -> Self {
        let base_url = env
            .get::<String>("CAMPUS_BASE_URL")
            .unwrap_or_else(|| "https://my.cic.ac.id".to_string())
            .trim_end_matches('/')
            .to_string();
        let mahasiswa_base = format!("{base_url}/portal/mahasiswa");
        let sipandai_base = format!("{base_url}/portal/sipandai");
        let sipandai_views_base = format!("{sipandai_base}/views");

        Self {
            login_page: env
                .get("CAMPUS_LOGIN_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/")),
            login_action: env
                .get("CAMPUS_LOGIN_ACTION")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=loginact")),
            logout: env
                .get("CAMPUS_LOGOUT_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=logout")),
            dashboard: env
                .get("CAMPUS_DASHBOARD_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=dashboard")),
            profile: env
                .get("CAMPUS_PROFILE_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=profile")),
            password: env
                .get("CAMPUS_PASSWORD_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=password")),
            password_action: env
                .get("CAMPUS_PASSWORD_ACTION_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=passwordact")),
            student_course: env
                .get("CAMPUS_STUDENT_COURSE_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=course")),
            student_credit: env
                .get("CAMPUS_STUDENT_CREDIT_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=credit")),
            student_finance: env
                .get("CAMPUS_STUDENT_FINANCE_URL")
                .unwrap_or_else(|| format!("{mahasiswa_base}/?mod=student&act=keuangan")),
            sipandai_dashboard: env
                .get("CAMPUS_SIPANDAI_DASHBOARD_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=dashboardmahasiswa")),
            sipandai_logout: env
                .get("CAMPUS_SIPANDAI_LOGOUT_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/controllers/logout.php")),
            class_detail: env
                .get("CAMPUS_CLASS_DETAIL_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=download")),
            sipandai_assignment: env
                .get("CAMPUS_SIPANDAI_ASSIGNMENT_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=send")),
            sipandai_attendance: env
                .get("CAMPUS_SIPANDAI_ATTENDANCE_URL")
                .unwrap_or_else(|| {
                    format!("{sipandai_views_base}/validasi/demo.php?mod=sipandai&act=discuss")
                }),
            discussion: env
                .get("CAMPUS_SIPANDAI_DISCUSS_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=discuss")),
            assignment_submit: env
                .get("CAMPUS_SIPANDAI_ASSIGNMENT_SUBMIT_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=sent")),
            attendance_submit: env
                .get("CAMPUS_SIPANDAI_ATTENDANCE_SUBMIT_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=actabsen")),
            assignment_delete: env
                .get("CAMPUS_SIPANDAI_ASSIGNMENT_DELETE_URL")
                .unwrap_or_else(|| format!("{sipandai_base}/?mod=sipandai&act=jobdel")),
            base_url,
            mahasiswa_base,
            sipandai_base,
            sipandai_views_base,
        }
    }
}

fn build_cache_resources(env: &Env) -> BTreeMap<String, u64> {
    let html_ttl = env.get("CAMPUS_CACHE_HTML_TTL").unwrap_or(300);

    BTreeMap::from([
        (
            "profile".to_string(),
            env.get("CAMPUS_CACHE_PROFILE_TTL").unwrap_or(600),
        ),
        ("sipandai_classes".to_string(), html_ttl),
        ("student_course".to_string(), html_ttl),
        (
            "payments".to_string(),
            env.get("CAMPUS_CACHE_DYNAMIC_TTL").unwrap_or(300),
        ),
        (
            "credit_total".to_string(),
            env.get("CAMPUS_CACHE_CREDIT_TTL").unwrap_or(1_800),
        ),
        (
            "class_catalog".to_string(),
            env.get("CAMPUS_CACHE_CLASS_CATALOG_TTL").unwrap_or(1_800),
        ),
        (
            "class_detail".to_string(),
            env.get("CAMPUS_CACHE_CLASS_DETAIL_TTL").unwrap_or(7_200),
        ),
        (
            "meeting_detail".to_string(),
            env.get("CAMPUS_CACHE_MEETING_DETAIL_TTL").unwrap_or(86_400),
        ),
        (
            "portal_context".to_string(),
            env.get("CAMPUS_CACHE_PORTAL_CONTEXT_TTL").unwrap_or(3_600),
        ),
        (
            "announcements".to_string(),
            env.get("CAMPUS_CACHE_ANNOUNCEMENTS_TTL").unwrap_or(900),
        ),
        (
            "krs".to_string(),
            env.get("CAMPUS_CACHE_KRS_TTL").unwrap_or(900),
        ),
        (
            "advising".to_string(),
            env.get("CAMPUS_CACHE_ADVISING_TTL").unwrap_or(3_600),
        ),
        (
            "krs_detail".to_string(),
            env.get("CAMPUS_CACHE_KRS_DETAIL_TTL").unwrap_or(21_600),
        ),
        (
            "khs".to_string(),
            env.get("CAMPUS_CACHE_GRADES_TTL").unwrap_or(3_600),
        ),
        (
            "skkm".to_string(),
            env.get("CAMPUS_CACHE_SKKM_TTL").unwrap_or(1_800),
        ),
        (
            "thesis".to_string(),
            env.get("CAMPUS_CACHE_THESIS_TTL").unwrap_or(3_600),
        ),
        (
            "library_links".to_string(),
            env.get("CAMPUS_CACHE_LIBRARY_TTL").unwrap_or(86_400),
        ),
        (
            "thesis_repository".to_string(),
            env.get("CAMPUS_CACHE_THESIS_REPOSITORY_TTL")
                .unwrap_or(43_200),
        ),
    ])
}

fn build_datasets() -> BTreeMap<String, PortalDatasetConfig> {
    BTreeMap::from([
        (
            "dashboard".to_string(),
            PortalDatasetConfig {
                fresh_for: 600,
                parameterized: false,
                cache_keys: strings(&["/api/dashboard", "/api/attendance/today"]),
                sync_keys: strings(&["dashboard-overview"]),
                detail_lookup_pages: None,
                archive: None,
                notify: vec![],
            },
        ),
        (
            "assignments".to_string(),
            PortalDatasetConfig {
                fresh_for: 600,
                parameterized: false,
                cache_keys: strings(&["/api/assignment/pending", "/api/action-items"]),
                sync_keys: strings(&["dashboard-pending-assignments", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: None,
                notify: vec![json!({
                    "type": "assignment_new",
                    "on": "added",
                    "records": "assignments",
                    "key": ["meeting_id"],
                    "title": "Tugas baru: :course_name",
                    "body": ":material_title",
                    "url": ":meeting_url|path"
                })],
            },
        ),
        (
            "classes".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&["/api/class"]),
                sync_keys: strings(&["class-index"]),
                detail_lookup_pages: None,
                archive: Some(json!({ "label": "Jadwal & kelas" })),
                notify: vec![],
            },
        ),
        (
            "lms_classes".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&["/api/lms/class"]),
                sync_keys: vec![],
                detail_lookup_pages: None,
                archive: None,
                notify: vec![],
            },
        ),
        (
            "schedule".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&["/api/schedule/class"]),
                sync_keys: vec![],
                detail_lookup_pages: None,
                archive: None,
                notify: vec![],
            },
        ),
        (
            "profile".to_string(),
            PortalDatasetConfig {
                fresh_for: 3_600,
                parameterized: false,
                cache_keys: strings(&["/api/profile"]),
                sync_keys: strings(&["profile"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Profil",
                    "requires": { "personal_data.nim": "@filled" },
                    "guards": [
                        { "type": "field", "path": "personal_data.nim", "label": "NIM" },
                        { "type": "field", "path": "personal_data.nama", "label": "Nama" }
                    ]
                })),
                notify: vec![],
            },
        ),
        (
            "payments".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/finance/payments",
                    "/api/finance/summary",
                    "/api/dashboard",
                    "/api/action-items",
                    "/api/thesis/readiness",
                ]),
                sync_keys: strings(&[
                    "finance",
                    "dashboard-overview",
                    "dashboard-action-items",
                    "thesis-index",
                ]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Keuangan",
                    "requires": { "summary.history_available": true },
                    "guards": [
                        { "type": "count", "records": "payment_history", "label": "Riwayat pembayaran" },
                        {
                            "type": "values",
                            "records": "payment_history",
                            "key": ["paid_at", "reference", "installment_stage", "study_year"],
                            "field": "amount",
                            "label": "Nominal pembayaran"
                        }
                    ]
                })),
                notify: vec![
                    json!({
                        "type": "bill_new",
                        "on": "added",
                        "records": "outstanding_bills",
                        "key": ["name", "installment_stage", "study_year"],
                        "requires": { "outstanding_summary.status": ["clear", "outstanding"] },
                        "title": "Tagihan baru: :name",
                        "body": ":amount_label",
                        "url": "/finance",
                        "urgency": "warning"
                    }),
                    json!({
                        "type": "bill_cleared",
                        "on": "changed",
                        "field": "outstanding_summary.status",
                        "ignore": "unknown",
                        "from": "outstanding",
                        "to": "clear",
                        "title": "Tagihan lunas tercatat",
                        "body": "Portal tidak lagi mencatat tagihan yang belum dibayar.",
                        "url": "/finance"
                    }),
                    json!({
                        "type": "payment_recorded",
                        "on": "added",
                        "records": "payment_history",
                        "key": ["paid_at", "amount", "reference", "installment_stage", "study_year"],
                        "requires": { "summary.history_available": true },
                        "title": "Pembayaran :amount_label tercatat",
                        "body": ":description · :paid_at_label",
                        "url": "/finance"
                    }),
                ],
            },
        ),
        (
            "exams".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&["/api/exam", "/api/action-items"]),
                sync_keys: strings(&["exam-index", "exam-show", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Ujian",
                    "requires": { "source": "exam_page" }
                })),
                notify: vec![json!({
                    "type": "exam_opened",
                    "on": "changed",
                    "records": "exams",
                    "key": ["course_code", "course_name"],
                    "field": "can_upload",
                    "to": "@true",
                    "requires": { "source": "exam_page" },
                    "title": "Ujian :course_name dibuka",
                    "body": "Unggah jawaban sebelum waktunya habis · :schedule",
                    "url": "/exam/:id",
                    "urgency": "critical"
                })],
            },
        ),
        (
            "class_detail".to_string(),
            PortalDatasetConfig {
                fresh_for: 900,
                parameterized: true,
                cache_keys: vec![],
                sync_keys: strings(&["class-show"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Detail kelas (presensi & tugas)",
                    "subject": ["course_info.name", "course_info.course_name"],
                    "exclude": ["students_list"],
                    "requires": {
                        "content_type": ["class_info", "students_list"],
                        "found": ["@true", "@empty"]
                    },
                    "guards": [
                        { "type": "count", "records": "attendance_info.meetings", "label": "Rekap presensi" },
                        {
                            "type": "values",
                            "records": "attendance_info.meetings",
                            "key": ["meeting_number"],
                            "field": "status",
                            "from": ["present", "late", "permit", "sick"],
                            "label": "Status presensi pertemuan",
                            "display": {
                                "present": "Hadir",
                                "late": "Terlambat",
                                "permit": "Izin",
                                "sick": "Sakit",
                                "absent": "Absen"
                            }
                        },
                        { "type": "count", "records": "assignment_history.assignments", "label": "Riwayat tugas terkumpul" }
                    ]
                })),
                notify: vec![],
            },
        ),
        (
            "meeting_detail".to_string(),
            PortalDatasetConfig {
                fresh_for: 900,
                parameterized: true,
                cache_keys: vec![],
                sync_keys: strings(&["meeting-show"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Detail pertemuan",
                    "subject": ["materials.main_topic", "materials.assignment_topic"],
                    "requires": { "found": true },
                    "guards": [{
                        "type": "field",
                        "path": "attendance_info.state",
                        "from": ["present", "late", "permit", "sick"],
                        "label": "Status presensi pertemuan",
                        "display": {
                            "present": "Hadir",
                            "late": "Terlambat",
                            "permit": "Izin",
                            "sick": "Sakit",
                            "absent": "Absen",
                            "unavailable": "Absensi tidak tersedia",
                            "open": "Belum absen",
                            "unknown": "tidak terbaca"
                        }
                    }]
                })),
                notify: vec![],
            },
        ),
        (
            "portal_context".to_string(),
            PortalDatasetConfig {
                fresh_for: 21_600,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/dashboard",
                    "/api/portal/context",
                    "/api/finance/summary",
                    "/api/action-items",
                ]),
                sync_keys: strings(&[
                    "dashboard-overview",
                    "portal-context",
                    "dashboard-action-items",
                ]),
                detail_lookup_pages: None,
                archive: None,
                notify: vec![
                    json!({
                        "type": "academic_period_changed",
                        "on": "changed",
                        "field": "academic_period.label",
                        "from": "@filled",
                        "title": "Periode akademik berganti",
                        "body": "Sekarang :academic_period.label. KRS, jadwal, dan tagihan semester baru menyusul di WeCIC.",
                        "url": "/dashboard"
                    }),
                    json!({
                        "type": "questionnaire_opened",
                        "on": "changed",
                        "field": "questionnaire.available",
                        "to": "@true",
                        "title": "Kuesioner perlu diisi",
                        "body": ":questionnaire.title",
                        "url": "/dashboard",
                        "urgency": "warning"
                    }),
                    json!({
                        "type": "portal_menu_added",
                        "on": "added",
                        "records": "sidebar_menu",
                        "key": ["href_act"],
                        "title": "Menu baru di portal: :label",
                        "body": "Menu ini belum ada di WeCIC. Buka lewat portal kampus.",
                        "url": "/more"
                    }),
                ],
            },
        ),
        (
            "announcements".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/announcement",
                    "/api/academic/krs",
                    "/api/finance/summary",
                    "/api/action-items",
                ]),
                sync_keys: strings(&["announcement-index", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: Some(json!({ "label": "Pengumuman" })),
                notify: vec![json!({
                    "type": "announcement_new",
                    "on": "added",
                    "records": "items",
                    "key": ["id"],
                    "when": { "duplicate_of": "@empty" },
                    "repeat_window_days": 7,
                    "title": "Pengumuman: :title",
                    "body": ":publisher_unit_short · :excerpt",
                    "url": "/announcement/:id"
                })],
            },
        ),
        (
            "announcement_page".to_string(),
            PortalDatasetConfig {
                fresh_for: 86_400,
                parameterized: true,
                cache_keys: vec![],
                sync_keys: strings(&["announcement-index"]),
                detail_lookup_pages: Some(4),
                archive: None,
                notify: vec![],
            },
        ),
        (
            "krs".to_string(),
            PortalDatasetConfig {
                fresh_for: 900,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/academic/krs",
                    "/api/academic/grades",
                    "/api/academic/transcript",
                    "/api/dashboard",
                    "/api/action-items",
                ]),
                sync_keys: strings(&["krs-index", "dashboard-overview", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "KRS",
                    "requires": { "found": true }
                })),
                notify: vec![
                    json!({
                        "type": "krs_validated",
                        "on": "changed",
                        "field": "status.code",
                        "ignore": "unknown",
                        "from": ["pending_dpa", "not_submitted"],
                        "to": "validated",
                        "requires": { "found": true },
                        "title": "KRS sudah divalidasi DPA",
                        "body": "KRS :academic_period.label sudah disetujui dosen pembimbing akademik.",
                        "url": "/krs"
                    }),
                    json!({
                        "type": "krs_validation_reopened",
                        "on": "changed",
                        "field": "status.code",
                        "ignore": "unknown",
                        "from": "validated",
                        "to": "pending_dpa",
                        "requires": { "found": true },
                        "title": "KRS kembali menunggu validasi DPA",
                        "body": "KRS :academic_period.label berubah dan perlu disetujui DPA lagi.",
                        "url": "/krs",
                        "urgency": "warning"
                    }),
                    json!({
                        "type": "krs_period_announced",
                        "on": "added",
                        "records": "periods",
                        "key": ["kind", "start", "end"],
                        "requires": { "found": true },
                        "title": "Jadwal :label",
                        "body": ":start|date sampai :end|date",
                        "url": "/krs"
                    }),
                ],
            },
        ),
        (
            "advising".to_string(),
            PortalDatasetConfig {
                fresh_for: 3_600,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/academic/advising",
                    "/api/academic/krs",
                    "/api/action-items",
                ]),
                sync_keys: strings(&["advising-index", "krs-index", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Perwalian",
                    "requires": { "found": true }
                })),
                notify: vec![],
            },
        ),
        (
            "krs_detail".to_string(),
            PortalDatasetConfig {
                fresh_for: 21_600,
                parameterized: true,
                cache_keys: vec![],
                sync_keys: strings(&["krs-show"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Detail KRS",
                    "subject": ["header.academic_year"],
                    "requires": { "found": true },
                    "guards": [
                        { "type": "count", "records": "courses", "label": "Mata kuliah di KRS" }
                    ]
                })),
                notify: vec![],
            },
        ),
        (
            "grades".to_string(),
            PortalDatasetConfig {
                fresh_for: 3_600,
                parameterized: false,
                cache_keys: strings(&[
                    "/api/academic/grades",
                    "/api/academic/transcript",
                    "/api/dashboard",
                    "/api/action-items",
                    "/api/thesis/readiness",
                ]),
                sync_keys: strings(&[
                    "grades-index",
                    "transcript-index",
                    "dashboard-overview",
                    "dashboard-action-items",
                    "thesis-index",
                ]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Nilai (KHS)",
                    "requires": { "found": true },
                    "guards": [
                        { "type": "count", "records": "semesters.*.courses", "label": "Mata kuliah di KHS" },
                        {
                            "type": "values",
                            "records": "semesters.*.courses",
                            "key": ["parent.label", "code"],
                            "field": "letter",
                            "label": "Nilai huruf"
                        }
                    ]
                })),
                notify: vec![
                    json!({
                        "type": "grade_released",
                        "on": "changed",
                        "records": "semesters.*.courses",
                        "key": ["parent.label", "code"],
                        "field": "letter",
                        "to": "@filled",
                        "requires": { "found": true },
                        "title": "Nilai :name keluar: :letter",
                        "body": ":parent.label · :sks SKS",
                        "url": "/grades",
                        "overflow": { "title": ":count nilai lain juga keluar", "url": "/grades" }
                    }),
                    json!({
                        "type": "ips_complete",
                        "on": "changed",
                        "records": "summary.computed.ips_series",
                        "key": ["label"],
                        "field": "is_complete",
                        "to": "@true",
                        "requires": { "found": true },
                        "title": "IPS :label: :ips",
                        "body": "Semua nilai semester ini sudah keluar.",
                        "url": "/grades"
                    }),
                ],
            },
        ),
        (
            "skkm".to_string(),
            PortalDatasetConfig {
                fresh_for: 1_800,
                parameterized: false,
                cache_keys: strings(&["/api/skkm", "/api/dashboard", "/api/action-items"]),
                sync_keys: strings(&["skkm-index", "dashboard-overview", "dashboard-action-items"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "SKKM",
                    "requires": { "found": true },
                    "guards": [
                        { "type": "count", "records": "entries", "label": "Kegiatan SKKM" },
                        {
                            "type": "values",
                            "records": "entries",
                            "key": ["name", "activity", "level", "type"],
                            "field": "status",
                            "from": "valid",
                            "label": "Status SKKM yang sudah valid",
                            "display": {
                                "valid": "Valid",
                                "invalid": "Ditolak",
                                "pending": "Menunggu"
                            }
                        }
                    ]
                })),
                notify: vec![
                    json!({
                        "type": "skkm_validated",
                        "on": "changed",
                        "records": "entries",
                        "key": ["name", "activity", "level", "type"],
                        "field": "status",
                        "ignore": "unknown",
                        "to": "valid",
                        "requires": { "found": true },
                        "title": "SKKM divalidasi: :name",
                        "body": ":points_label poin · :activity",
                        "url": "/skkm"
                    }),
                    json!({
                        "type": "skkm_rejected",
                        "on": "changed",
                        "records": "entries",
                        "key": ["name", "activity", "level", "type"],
                        "field": "status",
                        "ignore": "unknown",
                        "to": "invalid",
                        "requires": { "found": true },
                        "title": "SKKM ditolak: :name",
                        "body": "Periksa lagi data dan berkas kegiatan ini di halaman SKKM.",
                        "url": "/skkm",
                        "urgency": "warning"
                    }),
                ],
            },
        ),
        (
            "thesis".to_string(),
            PortalDatasetConfig {
                fresh_for: 43_200,
                parameterized: false,
                cache_keys: strings(&["/api/thesis", "/api/thesis/readiness"]),
                sync_keys: strings(&["thesis-index"]),
                detail_lookup_pages: None,
                archive: Some(json!({
                    "label": "Skripsi",
                    "requires": { "found": true }
                })),
                notify: vec![json!({
                    "type": "thesis_status_changed",
                    "on": "changed",
                    "field": "status.state",
                    "ignore": "unknown",
                    "requires": { "found": true },
                    "title": "Status skripsi di portal berubah",
                    "body": "Cek status e-Skripsi dan kesiapanmu di WeCIC.",
                    "url": "/thesis"
                })],
            },
        ),
        (
            "library".to_string(),
            PortalDatasetConfig {
                fresh_for: 604_800,
                parameterized: false,
                cache_keys: strings(&["/api/library"]),
                sync_keys: strings(&["library-index"]),
                detail_lookup_pages: None,
                archive: None,
                notify: vec![],
            },
        ),
        (
            "thesis_repository".to_string(),
            PortalDatasetConfig {
                fresh_for: 86_400,
                parameterized: false,
                cache_keys: strings(&["/api/library/theses", "/api/library"]),
                sync_keys: strings(&["library-theses", "library-index"]),
                detail_lookup_pages: None,
                archive: None,
                notify: vec![],
            },
        ),
    ])
}

fn build_endpoints(urls: &PortalUrls) -> BTreeMap<String, PortalEndpointConfig> {
    let mahasiswa_root = format!("{}/", urls.mahasiswa_base);
    let sipandai_root = format!("{}/", urls.sipandai_base);

    BTreeMap::from([
        (
            "login_page".to_string(),
            endpoint(
                "GET",
                &urls.login_page,
                &[],
                "Displays the CIC portal login form.",
                "authentication",
                "high",
                false,
                &[],
            ),
        ),
        (
            "login".to_string(),
            endpoint(
                "POST",
                &urls.login_action,
                &[("mod", "loginact")],
                "Authenticates the user and stores the PHPSESSID cookie.",
                "authentication",
                "high",
                false,
                &[],
            ),
        ),
        (
            "student_logout".to_string(),
            endpoint(
                "GET",
                &urls.logout,
                &[("mod", "logout")],
                "Logs out from the mahasiswa portal session.",
                "authentication",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "sipandai_logout".to_string(),
            endpoint(
                "GET",
                &urls.sipandai_logout,
                &[],
                "Logs out from the SIPANDAI portal session.",
                "authentication",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "dashboard".to_string(),
            endpoint(
                "GET",
                &urls.dashboard,
                &[("mod", "student"), ("act", "dashboard")],
                "Main portal dashboard (Test 2).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "profile".to_string(),
            endpoint(
                "GET",
                &urls.profile,
                &[("mod", "student"), ("act", "profile")],
                "Student profile data (Test 3).",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "password_form".to_string(),
            endpoint(
                "GET",
                &urls.password,
                &[("mod", "student"), ("act", "password")],
                "Student password change form.",
                "action",
                "high",
                true,
                &[],
            ),
        ),
        (
            "password_submit".to_string(),
            endpoint(
                "POST",
                &urls.password_action,
                &[("mod", "student"), ("act", "passwordact")],
                "Submit student password change payload.",
                "action",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_course".to_string(),
            endpoint(
                "GET",
                &urls.student_course,
                &[("mod", "student"), ("act", "course")],
                "Student course schedule with room info (Test 4).",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_finance".to_string(),
            endpoint(
                "GET",
                &urls.student_finance,
                &[("mod", "student"), ("act", "keuangan")],
                "Student payment history / financial records.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "sipandai_dashboard".to_string(),
            endpoint(
                "GET",
                &urls.sipandai_dashboard,
                &[("mod", "sipandai"), ("act", "dashboardmahasiswa")],
                "SIPANDAI dashboard (Test 5).",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "course_materials".to_string(),
            endpoint(
                "GET",
                &urls.class_detail,
                &[("mod", "sipandai"), ("act", "download")],
                "Course materials list for a given class (Test 6).",
                "data",
                "high",
                true,
                &["id", "dosen_id", "course_id"],
            ),
        ),
        (
            "discussion".to_string(),
            endpoint(
                "GET",
                &urls.discussion,
                &[("mod", "sipandai"), ("act", "discuss")],
                "Discussion/forum detail for a course material (Test 7).",
                "data",
                "medium",
                true,
                &["id", "courses_id"],
            ),
        ),
        (
            "assignment_form".to_string(),
            endpoint(
                "GET",
                &urls.sipandai_assignment,
                &[("mod", "sipandai"), ("act", "send")],
                "Assignment upload form (Test 8).",
                "action",
                "high",
                true,
                &["courses_id", "id", "pertemuan"],
            ),
        ),
        (
            "qr_attendance_page".to_string(),
            endpoint(
                "GET",
                &urls.sipandai_attendance,
                &[("mod", "sipandai"), ("act", "discuss")],
                "QR attendance validation page (Test 9).",
                "data",
                "high",
                true,
                &["id", "course_id"],
            ),
        ),
        (
            "assignment_submit".to_string(),
            endpoint(
                "POST",
                &urls.assignment_submit,
                &[("mod", "sipandai"), ("act", "sent")],
                "Submit assignment upload payload (Test 10).",
                "action",
                "high",
                true,
                &["courses_id", "id", "pertemuan"],
            ),
        ),
        (
            "attendance_submit".to_string(),
            endpoint(
                "POST",
                &urls.attendance_submit,
                &[("mod", "sipandai"), ("act", "actabsen")],
                "Submit QR attendance code (Test 11).",
                "action",
                "high",
                true,
                &["modulesid", "courseid"],
            ),
        ),
        (
            "attendance_qr_submit".to_string(),
            endpoint(
                "POST",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "discussabsen")],
                "Submit QR attendance code directly to discussabsen.",
                "action",
                "high",
                true,
                &["id", "courses_id"],
            ),
        ),
        (
            "assignment_delete".to_string(),
            endpoint(
                "GET",
                &urls.assignment_delete,
                &[("mod", "sipandai"), ("act", "jobdel")],
                "Delete uploaded assignment entry (Test 12).",
                "action",
                "high",
                true,
                &["id", "idx", "pertemuan"],
            ),
        ),
        (
            "exam_upload_form".to_string(),
            endpoint(
                "GET",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "sendujian")],
                "Exam (UAS/UTS) upload form page.",
                "action",
                "high",
                true,
                &["id"],
            ),
        ),
        (
            "exam_submit".to_string(),
            endpoint(
                "POST",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "sentujian")],
                "Submit exam (UAS/UTS) upload.",
                "action",
                "high",
                true,
                &[],
            ),
        ),
        (
            "exam_list".to_string(),
            endpoint(
                "GET",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "ujian")],
                "List of exams (UAS/UTS) for student.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_announcement".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "pengumuman")],
                "University announcements (3 per page, optional page).",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_questionnaire_form".to_string(),
            endpoint(
                "POST",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "kuesionerform")],
                "Opens the VMTS questionnaire form (body: vmts). Never called automatically.",
                "action",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_credit".to_string(),
            endpoint(
                "GET",
                &urls.student_credit,
                &[("mod", "student"), ("act", "credit")],
                "Reg & KRS Online: KRS period, validation status and planned courses.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_advising".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "perwalian")],
                "Perwalian: academic advisor (DPA) and KRS history.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_krs_detail".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "viewkrs")],
                "KRS detail of one semester plus the full KHS (id = krs id from the KRS history).",
                "data",
                "high",
                true,
                &["id"],
            ),
        ),
        (
            "student_krs_print".to_string(),
            endpoint(
                "GET",
                format!("{}/views/cetakkrs/print.php", urls.mahasiswa_base),
                &[],
                "Printable proof of the current KRS (the portal ignores id).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skkm".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "skkm")],
                "SIREKA: SKKM point statistics and entries.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "student_skkm_add_form".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "addskkm")],
                "SKKM upload form.",
                "action",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skkm_submit".to_string(),
            endpoint(
                "POST",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "addskkm")],
                "Submit an SKKM entry (multipart: data[nama_kegiatan], berkas, data[kegiatan_id], data[tingkat_id], data[jenis_id], cmd=Simpan).",
                "action",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skkm_kegiatan_options".to_string(),
            endpoint(
                "POST",
                format!("{}/views/skkm/get_kegiatan.php", urls.mahasiswa_base),
                &[],
                "SKKM activity options (<option> fragment, empty body).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skkm_tingkat_options".to_string(),
            endpoint(
                "POST",
                format!("{}/views/skkm/get_tingkat.php", urls.mahasiswa_base),
                &[],
                "SKKM level options for an activity (body: kegiatan).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skkm_jenis_options".to_string(),
            endpoint(
                "POST",
                format!("{}/views/skkm/get_jenis.php", urls.mahasiswa_base),
                &[],
                "SKKM type options for a level (body: tingkat).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_simasita".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "simasita")],
                "SiMASITA: thesis requirements and SOP.",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_skripsi".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "skripsi")],
                "Thesis (e-Skripsi) status.",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_ebook".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "ebook")],
                "e-Book and digital library links.",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "student_repository".to_string(),
            endpoint(
                "GET",
                &mahasiswa_root,
                &[("mod", "student"), ("act", "repositori")],
                "Thesis repository (optional page).",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "sipandai_score".to_string(),
            endpoint(
                "GET",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "score")],
                "SIPANDAI Kartu Hasil Studi (KHS) for every semester.",
                "data",
                "high",
                true,
                &[],
            ),
        ),
        (
            "sipandai_transcript_print".to_string(),
            endpoint(
                "GET",
                format!("{}/transcripts/print.php", urls.sipandai_views_base),
                &[],
                "Printable official transcript.",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "exam_card".to_string(),
            endpoint(
                "GET",
                format!("{}/ujian/kartuujian.php", urls.sipandai_views_base),
                &[],
                "Printable exam card.",
                "data",
                "medium",
                true,
                &[],
            ),
        ),
        (
            "meeting_conformity".to_string(),
            endpoint(
                "GET",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "kesesuaian")],
                "Confirm whether a meeting followed the RPS (GET with write effect; payload comes from the server-side href).",
                "action",
                "medium",
                true,
                &[
                    "subject",
                    "pertemuan",
                    "courses",
                    "dosen",
                    "sesuai",
                    "modules",
                ],
            ),
        ),
        (
            "exam_submission_delete".to_string(),
            endpoint(
                "GET",
                &sipandai_root,
                &[("mod", "sipandai"), ("act", "jobdelujian")],
                "Delete an uploaded exam answer (GET with write effect).",
                "action",
                "high",
                true,
                &["id"],
            ),
        ),
    ])
}

impl PortalPhpCacheConfig {
    fn from_env(env: &Env) -> Option<Self> {
        let store: String = env
            .get("PORTAL_PHP_CACHE_STORE")
            .unwrap_or_else(|| "database".into());
        let app_name = env
            .get::<String>("PORTAL_PHP_APP_NAME")
            .unwrap_or_else(|| "laravel".into());
        let app_slug = app_name
            .replace('@', " at ")
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        let cache_prefix: String = env
            .get("PORTAL_PHP_CACHE_PREFIX")
            .unwrap_or_else(|| format!("{app_slug}-cache-"));
        let (store, prefix) = match store.as_str() {
            "database" => (
                PortalPhpCacheStore::Database {
                    table: env.get("DB_CACHE_TABLE").unwrap_or_else(|| "cache".into()),
                    connection: env
                        .get::<String>("DB_CACHE_CONNECTION")
                        .filter(|name| !name.is_empty()),
                },
                cache_prefix,
            ),
            "redis" => {
                let redis_prefix: String = env
                    .get("PORTAL_PHP_REDIS_PREFIX")
                    .unwrap_or_else(|| format!("{app_slug}-database-"));
                (
                    PortalPhpCacheStore::Redis {
                        connection: env
                            .get("REDIS_CACHE_CONNECTION")
                            .unwrap_or_else(|| "cache".into()),
                        url: env.get("PORTAL_PHP_REDIS_CACHE_URL"),
                    },
                    format!("{redis_prefix}{cache_prefix}"),
                )
            }
            _ => return None,
        };
        Some(Self {
            prefix,
            store,
            session_prefix: env.get("PORTAL_PHP_CAMPUS_SESSION_PREFIX"),
        })
    }
}

impl PortalConfig {
    #[must_use]
    pub fn from_env(env: &Env) -> Self {
        let urls = PortalUrls::from_env(env);
        let endpoints = build_endpoints(&urls);

        Self {
        base_url: urls.base_url,
        login_url: urls.login_page,
        login_action: urls.login_action,
        student_credit_url: urls.student_credit,
        request_timeout: env.get("CAMPUS_REQUEST_TIMEOUT").unwrap_or(30),
        request_delay: env.get("CAMPUS_REQUEST_DELAY").unwrap_or(1_000),
        session_prefix: env
            .get("CAMPUS_SESSION_PREFIX")
            .unwrap_or_else(|| "cic_session_".to_string()),
        auto_relogin: env.get("CAMPUS_AUTO_RELOGIN").unwrap_or(false),
        session_refresh_interval: env.get("CAMPUS_SESSION_REFRESH_INTERVAL").unwrap_or(1_200),
        session_idle_timeout: env.get("CAMPUS_SESSION_IDLE_TIMEOUT").unwrap_or(7_200),
        session_activity_touch_interval: env
            .get("CAMPUS_SESSION_ACTIVITY_TOUCH_INTERVAL")
            .unwrap_or(60),
        cache: PortalCacheConfig {
            resources: build_cache_resources(env),
            default_ttl: env.get("CAMPUS_CACHE_HTML_TTL").unwrap_or(300),
            php: PortalPhpCacheConfig::from_env(env),
        },
        sync: PortalSyncConfig {
            lock_ttl: env.get("PORTAL_SYNC_LOCK_TTL").unwrap_or(300),
            lock_wait: env.get("PORTAL_SYNC_LOCK_WAIT").unwrap_or(20),
            force_cooldown: env.get("PORTAL_SYNC_FORCE_COOLDOWN").unwrap_or(30),
            failure_backoff: env.get("PORTAL_SYNC_FAILURE_BACKOFF").unwrap_or(120),
            build_failure_backoff: env.get("PORTAL_SYNC_BUILD_FAILURE_BACKOFF").unwrap_or(900),
            snapshot_retention: env.get("PORTAL_SNAPSHOT_RETENTION").unwrap_or(604_800),
            bulk_request_delay: env.get("CAMPUS_BULK_REQUEST_DELAY").unwrap_or(250),
            warmup_datasets: strings(&[
                "portal_context",
                "krs",
                "advising",
                "payments",
                "grades",
                "skkm",
                "announcements",
                "exams",
            ]),
            warmup_delay: env.get("PORTAL_SYNC_WARMUP_DELAY").unwrap_or(5),
            keepalive_warmup: env.get("PORTAL_SYNC_KEEPALIVE_WARMUP").unwrap_or(true),
        },
        academic: PortalAcademicConfig {
            target_sks: env.get("CAMPUS_ACADEMIC_TARGET_SKS").unwrap_or(144),
        },
        skkm: PortalSkkmConfig {
            required_points: env.get("CAMPUS_SKKM_REQUIRED_POINTS"),
        },
        thesis: PortalThesisConfig {
            default_thresholds: PortalThesisThresholdsConfig {
                min_sks: BTreeMap::from([
                    (
                        "D3".to_string(),
                        env.get("CAMPUS_THESIS_MIN_SKS_D3").unwrap_or(90),
                    ),
                    (
                        "S1".to_string(),
                        env.get("CAMPUS_THESIS_MIN_SKS_S1").unwrap_or(120),
                    ),
                ]),
                min_ipk: env.get("CAMPUS_THESIS_MIN_IPK").unwrap_or(2.0),
                max_d: env.get("CAMPUS_THESIS_MAX_D").unwrap_or(2),
                allow_e: false,
            },
        },
        library: PortalLibraryConfig {
            fallback_links: vec![
                PortalLibraryLinkConfig {
                    title: "Perpustakaan UCIC".to_string(),
                    url: Some("https://pustaka.cic.ac.id/".to_string()),
                    internal_route: None,
                    requires_account: false,
                },
                PortalLibraryLinkConfig {
                    title: "Digital Library Mahardika".to_string(),
                    url: Some("https://digilib.mahardika.ac.id/".to_string()),
                    internal_route: None,
                    requires_account: false,
                },
                PortalLibraryLinkConfig {
                    title: "Repository USNI".to_string(),
                    url: Some("https://repository.usni.ac.id/".to_string()),
                    internal_route: None,
                    requires_account: false,
                },
                PortalLibraryLinkConfig {
                    title: "UCIC Library".to_string(),
                    url: Some("https://uciclibrary.perpustakaan.co.id/home.ks".to_string()),
                    internal_route: None,
                    requires_account: true,
                },
                PortalLibraryLinkConfig {
                    title: "eBook UCIC".to_string(),
                    url: Some("https://ebook.cic.ac.id/home/daftar".to_string()),
                    internal_route: None,
                    requires_account: true,
                },
                PortalLibraryLinkConfig {
                    title: "Repositori Skripsi".to_string(),
                    url: None,
                    internal_route: Some("/library/theses".to_string()),
                    requires_account: false,
                },
            ],
        },
        actions: PortalActionsConfig {
            ledger_ttl: env.get("PORTAL_ACTION_LEDGER_TTL").unwrap_or(1_800),
            upload_time_limit: env.get("PORTAL_UPLOAD_TIME_LIMIT").unwrap_or(180),
            upload_request_timeout: env.get("PORTAL_UPLOAD_REQUEST_TIMEOUT").unwrap_or(120),
        },
        datasets: build_datasets(),
        scraping: PortalScrapingConfig {
            max_retries: 3,
            retry_delay: 1_000,
            web_request_timeout: env.get("CAMPUS_WEB_REQUEST_TIMEOUT").unwrap_or(15),
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/91.0.4472.124 Safari/537.36".to_string(),
            secure_dns_url: env
                .get("CAMPUS_SECURE_DNS_URL")
                .unwrap_or_else(|| "https://chrome.cloudflare-dns.com/dns-query".to_string()),
            download_timeout: env.get("CAMPUS_DOWNLOAD_TIMEOUT").unwrap_or(120),
            download_read_timeout: env.get("CAMPUS_DOWNLOAD_READ_TIMEOUT").unwrap_or(30),
            download_max_bytes: env.get("CAMPUS_DOWNLOAD_MAX_BYTES").unwrap_or(52_428_800),
        },
        security: PortalSecurityConfig {
            login_rate_limit_attempts: env.get("CAMPUS_LOGIN_RATE_LIMIT_ATTEMPTS").unwrap_or(5),
            login_rate_limit_decay: env.get("CAMPUS_LOGIN_RATE_LIMIT_DECAY").unwrap_or(300),
            login_failure_attempts_per_ip: env
                .get("CAMPUS_LOGIN_FAILURE_ATTEMPTS_PER_IP")
                .unwrap_or(30),
            action_rate_limit_attempts: env.get("CAMPUS_ACTION_RATE_LIMIT_ATTEMPTS").unwrap_or(10),
            action_rate_limit_decay: env.get("CAMPUS_ACTION_RATE_LIMIT_DECAY").unwrap_or(60),
            read_rate_limit_attempts: env.get("CAMPUS_READ_RATE_LIMIT_ATTEMPTS").unwrap_or(60),
            channel_auth_rate_limit_attempts: env
                .get("CAMPUS_CHANNEL_AUTH_RATE_LIMIT_ATTEMPTS")
                .unwrap_or(30),
            trusted_proxies: non_empty(env, "TRUSTED_PROXIES"),
        },
        endpoints,
        notifications: PortalNotificationsConfig {
            baseline_retention: env
                .get("PORTAL_NOTIFICATION_BASELINE_RETENTION")
                .unwrap_or(15_552_000),
            retention_days: env.get("PORTAL_NOTIFICATION_RETENTION_DAYS").unwrap_or(90),
            max_per_sync: env.get("PORTAL_NOTIFICATION_MAX_PER_SYNC").unwrap_or(5),
            max_baseline_records: 500,
            page_size: 30,
        },
        mobile: PortalMobileConfig {
            token_retention_days: env.get("PORTAL_MOBILE_TOKEN_RETENTION_DAYS").unwrap_or(30),
            push_token_retention_days: env.get("PORTAL_PUSH_TOKEN_RETENTION_DAYS").unwrap_or(60),
            away_reminders: env.get("PORTAL_AWAY_REMINDERS_ENABLED").unwrap_or(true),
            away_reminder_max_data_age: env
                .get("PORTAL_AWAY_REMINDER_MAX_DATA_AGE")
                .unwrap_or(86_400),
        },
        archive: PortalArchiveConfig {
            enabled: env.get("PORTAL_ARCHIVE_ENABLED").unwrap_or(true),
            max_versions: env.get("PORTAL_ARCHIVE_MAX_VERSIONS").unwrap_or(30),
            volatile_keys: strings(&[
                "extracted_at",
                "generated_at",
                "last_updated",
                "request_url",
            ]),
            offline_login: env.get("PORTAL_ARCHIVE_OFFLINE_LOGIN").unwrap_or(true),
            offline_login_days: env.get("PORTAL_ARCHIVE_OFFLINE_LOGIN_DAYS").unwrap_or(30),
            offline_resume: env.get("PORTAL_ARCHIVE_OFFLINE_RESUME").unwrap_or(true),
            offline_resume_interval: env
                .get("PORTAL_ARCHIVE_OFFLINE_RESUME_INTERVAL")
                .unwrap_or(120),
            offline_resume_max_interval: env
                .get("PORTAL_ARCHIVE_OFFLINE_RESUME_MAX_INTERVAL")
                .unwrap_or(900),
            files: PortalArchiveFilesConfig {
                enabled: env.get("PORTAL_ARCHIVE_FILES_ENABLED").unwrap_or(true),
                disk: non_empty(env, "PORTAL_ARCHIVE_FILES_DISK")
                    .unwrap_or_else(|| "local".to_string()),
                max_file_size: env.get("PORTAL_ARCHIVE_MAX_FILE_SIZE").unwrap_or(26_214_400),
            },
            owner_key: non_empty(env, "PORTAL_OWNER_KEY"),
            previous_owner_keys: csv_list(env, "PORTAL_PREVIOUS_OWNER_KEYS"),
        },
        outbox: PortalOutboxConfig {
            enabled: env.get("PORTAL_OUTBOX_ENABLED").unwrap_or(true),
            retention_days: env.get("PORTAL_OUTBOX_RETENTION_DAYS").unwrap_or(30),
            flush_start_budget: 240,
        },
        background_sync: PortalBackgroundSyncConfig {
            enabled: env.get("PORTAL_BACKGROUND_SYNC_ENABLED").unwrap_or(true),
            interval: env.get("PORTAL_BACKGROUND_SYNC_INTERVAL").unwrap_or(180),
            credential_days: env
                .get("PORTAL_BACKGROUND_SYNC_CREDENTIAL_DAYS")
                .unwrap_or(30),
            batch_size: env.get("PORTAL_BACKGROUND_SYNC_BATCH_SIZE").unwrap_or(10),
            datasets: strings(&[
                "portal_context",
                "profile",
                "classes",
                "dashboard",
                "assignments",
                "krs",
                "advising",
                "payments",
                "grades",
                "skkm",
                "announcements",
                "exams",
            ]),
            courses: PortalBackgroundSyncCoursesConfig {
                enabled: env
                    .get("PORTAL_BACKGROUND_SYNC_COURSES_ENABLED")
                    .unwrap_or(true),
                interval: env
                    .get("PORTAL_BACKGROUND_SYNC_COURSES_INTERVAL")
                    .unwrap_or(1_440),
            },
        },
        realtime: PortalRealtimeConfig {
            notifications: PortalRealtimeNotificationsConfig {
                scan_lock_ttl: env
                    .get("PORTAL_NOTIFICATION_SCAN_LOCK_TTL")
                    .unwrap_or(300),
                scan_interval: env
                    .get("PORTAL_NOTIFICATION_SCAN_INTERVAL")
                    .unwrap_or(600),
                follow_up_resync_after: env
                    .get("PORTAL_NOTIFICATION_FOLLOW_UP_RESYNC_AFTER")
                    .unwrap_or(3_600),
            },
        },
        demo: env.get("PORTAL_DEMO").unwrap_or(false),
        reviewer: PortalReviewerConfig {
            username: env.get("PORTAL_REVIEWER_USERNAME").unwrap_or_default(),
            password: env.get("PORTAL_REVIEWER_PASSWORD").unwrap_or_default(),
        },
        maintainers: csv_list(env, "PORTAL_MAINTAINERS"),
            debug: PortalDebugConfig {
                record_action_responses: env
                    .get("PORTAL_RECORD_ACTION_RESPONSES")
                    .unwrap_or(false),
                allow_in_production: env
                    .get("PORTAL_DEBUG_ALLOW_IN_PRODUCTION")
                    .unwrap_or(false),
                capture_path: non_empty(env, "PORTAL_CAPTURE_PATH")
                    .unwrap_or_else(|| "storage/app/portal-captures".to_string()),
            },
        }
    }
}

use laravel::Application;
use laravel::foundation::ApplicationBuilder;

pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "memory"),
            ("FEATURE_STORE", "memory"),
            ("MAIL_MAILER", "log"),
            ("OTEL_SDK_DISABLED", "true"),
            ("QUEUE_CONNECTION", "sync"),
            ("SESSION_DRIVER", "memory"),
            ("SMS_SENDER", "log"),
            ("WORKFLOW_STORE", "memory"),
            ("CAMPUS_BASE_URL", "https://portal.invalid"),
            (
                "CAMPUS_LOGIN_URL",
                "https://portal.invalid/portal/mahasiswa/",
            ),
            (
                "CAMPUS_LOGIN_ACTION",
                "https://portal.invalid/portal/mahasiswa/?mod=loginact",
            ),
            (
                "CAMPUS_DASHBOARD_URL",
                "https://portal.invalid/portal/mahasiswa/?mod=student&act=dashboard",
            ),
        ])
}

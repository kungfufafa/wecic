use app::auth::sanctum::{ParsedSanctumToken, hash_sanctum_token};
use app::config::services::SanctumConfig;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use laravel::Application;
use laravel::crypt::{self, Encrypted};
use laravel::db;
use laravel::model::{create, model};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// Deterministic test-only APP_KEY (bytes 0x01..=0x20) used to generate the PHP fixtures below.
const TEST_APP_KEY: &str = "base64:AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
// Deterministic previous key for rotation test (bytes 0x21..=0x40).
const TEST_NEW_APP_KEY: &str = "base64:ISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0A=";

// Generated with PHP 8.4 using Laravel's AES-256-CBC + HMAC-SHA256 Encrypter format (serialize = false),
// matching Eloquent's `'encrypted'` cast (NotebookAiSetting).
const PHP_ENCRYPTED_STRING: &str = "eyJpdiI6IkVCRVNFeFFWRmhjWUdSb2JIQjBlSHc9PSIsInZhbHVlIjoiRW9wUXMyZHpQdmtLR1pNWnNoQm5GVzZWRXoyR1pLanJobUlGSEY2a2RjVT0iLCJtYWMiOiJkOGRmNzE5MDA2ZWEwZjc3OWU5MmI4ZWE0ZDNkNzVkNzdhZGM5N2U5OTg2MzdjMzU0ODQxNzY5ZjYzOTNmNWRkIiwidGFnIjoiIn0=";

// Generated with PHP 8.4 using Laravel's AES-256-CBC + HMAC-SHA256 Encrypter format (serialize = false),
// matching Eloquent's `'encrypted:array'` cast (PortalOfflineAccount, PortalArchiveVersion, PortalOutboxItem)
// and PortalSessionManager::sealCookies().
const PHP_ENCRYPTED_ARRAY: &str = "eyJpdiI6IkVCRVNFeFFWRmhjWUdSb2JIQjBlSHc9PSIsInZhbHVlIjoiOWY3ZEZRQU1TSUJCVHBUL0tyRlBHS0FwNmhyWTlhRTk5VnQ3YnlKd043RTFNWFBQM3dSY2ZnZjhaOTRuQTJobzN0R3FXVml2ajZUZHFxMmRuOGIrNmc9PSIsIm1hYyI6IjRiNzVlMWRjMDQzMjhiMTUyZWMwMmI3NWFjMTMyMDgzYzFmOGJlMTM1OWMzYzNjNzc2ODJjODE4YmU2ZjA0YmIiLCJ0YWciOiIifQ==";

// Generated with PHP 8.4 using Laravel's Encrypter::encrypt($json, serialize: true),
// matching PortalSessionManager::encryptCredentials() (the one place in PHP wecic that serializes).
const PHP_ENCRYPTED_SERIALIZED_CREDS: &str = "eyJpdiI6IkVCRVNFeFFWRmhjWUdSb2JIQjBlSHc9PSIsInZhbHVlIjoiVHFhSGRZOHBldVlQV3JJRW15QkdzZzlHZldldlJOM2dQbGdOa1BuTGMyN0tWU3NrenN5Qy9IZit0L0ZxWGxqSU1YWEY5SUxRVWJsWTZHN3lMSmRRWVVXQmk4TDMyUFZ3Mnlpb2YwVG9vTUVYWWlkQ1ZkK0w0R0JzSkxHWnlTMStTMnhMR1lMTFMyamRJNkJVYWF0SGt3PT0iLCJtYWMiOiIyNGM3NzAwYTg3ZTM1OTUwMDczZTQ1M2ZmMDQyZDE5YTU2MWQxMjVjYmI4YzZlZDU3NmY4YzQ3ZTNjOWU0NWIzIiwidGFnIjoiIn0=";

// Generated with PHP 8.4 hash('sha256', 'mycic_40charRandomSanctumPlaintextToken0001'),
// matching Laravel Sanctum v4 PersonalAccessToken storage with SANCTUM_TOKEN_PREFIX=mycic_.
const PHP_SANCTUM_BEARER: &str = "42|mycic_40charRandomSanctumPlaintextToken0001";
const PHP_SANCTUM_STORED_HASH: &str =
    "6038ee4bbbd3150782bc62b1b07fcdf7c46fe89880c3d6a006c66f01f6f51085";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, db::Json)]
struct StudentUserInfo {
    nim: String,
    nama: String,
    roles: Vec<String>,
}

#[model(table = "compat_encrypted_records")]
struct CompatEncryptedRecord {
    pub id: i64,
    #[serde(skip)]
    pub api_key: Encrypted<String>,
    #[serde(skip)]
    pub user_info: Encrypted<StudentUserInfo>,
}

fn compat_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_KEY", TEST_APP_KEY),
            ("APP_CIPHER", "AES-256-CBC"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .create()
}

fn rotated_key_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_KEY", TEST_NEW_APP_KEY),
            ("APP_PREVIOUS_KEYS", TEST_APP_KEY),
            ("APP_CIPHER", "AES-256-CBC"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .create()
}

#[laravel::test(app = compat_app)]
async fn php_laravel_aes_256_cbc_ciphertexts_decrypt_in_rust(_app: Application) {
    // 1. Eloquent `'encrypted'` cast (NotebookAiSetting) -> direct 1:1 compatibility.
    let decrypted_key = crypt::decrypt_string(PHP_ENCRYPTED_STRING)
        .expect("Laravel Rust should decrypt PHP AES-256-CBC encrypted string");
    assert_eq!(decrypted_key, "AIzaSyTestKey-wecic-12345");

    // 2. Eloquent `'encrypted:array'` cast & PortalSessionManager::sealCookies() -> direct 1:1 compatibility.
    let decrypted_info: StudentUserInfo = crypt::decrypt(PHP_ENCRYPTED_ARRAY)
        .expect("Laravel Rust should decrypt PHP AES-256-CBC encrypted:array JSON");
    assert_eq!(
        decrypted_info,
        StudentUserInfo {
            nim: "202301001".to_string(),
            nama: "Budi Santoso".to_string(),
            roles: vec!["student".to_string()],
        }
    );

    // 3. PortalSessionManager::encryptCredentials() uses PHP Encrypter::encrypt($json) with serialize=true.
    // The AES-256-CBC + HMAC-SHA256 envelope decrypts cleanly, yielding PHP's `s:<len>:"<json>";` string.
    let decrypted_serialized = crypt::decrypt_string(PHP_ENCRYPTED_SERIALIZED_CREDS)
        .expect("Laravel Rust should decrypt PHP AES-256-CBC serialized payload envelope");
    let rest = decrypted_serialized
        .strip_prefix("s:")
        .expect("PHP serialized string starts with s:");
    let (len_str, quoted) = rest
        .split_once(":\"")
        .expect("PHP serialized string has length prefix");
    let expected_len: usize = len_str.parse().expect("valid byte length");
    let inner_json = quoted
        .strip_suffix("\";")
        .expect("PHP serialized string ends with \";");
    assert_eq!(inner_json.len(), expected_len);
    let creds: Value = serde_json::from_str(inner_json).expect("inner credentials JSON parses");
    assert_eq!(creds["username"], "202301001");
    assert_eq!(creds["password"], "p@ssw0rd!");
}

#[laravel::test(app = compat_app)]
async fn encrypted_model_column_is_wire_compatible_with_php_eloquent(_app: Application) {
    db::query!(
        "CREATE TABLE compat_encrypted_records (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            api_key TEXT NOT NULL,
            user_info TEXT NOT NULL
        )"
    )
    .statement()
    .await
    .expect("create compat table");

    // Insert raw PHP-generated ciphertexts directly into SQLite (simulating existing PHP rows).
    let row_id = 1_i64;
    db::query!(
        "INSERT INTO compat_encrypted_records (id, api_key, user_info) VALUES ({row_id}, {PHP_ENCRYPTED_STRING}, {PHP_ENCRYPTED_ARRAY})"
    )
    .insert()
    .await
    .expect("insert PHP ciphertext row");

    // Read the PHP row through Laravel Rust's `Encrypted<T>` model columns.
    let loaded = CompatEncryptedRecord::find(1_i64)
        .await
        .expect("query succeeds")
        .expect("row exists");
    assert_eq!(&*loaded.api_key, "AIzaSyTestKey-wecic-12345");
    assert_eq!(loaded.user_info.nim, "202301001");
    assert_eq!(loaded.user_info.nama, "Budi Santoso");
    assert!(!loaded.api_key.uses_previous_key());

    // Write a new row via Laravel Rust's `Encrypted<T>` and verify the stored DB ciphertext
    // matches PHP Laravel's base64(json({iv, value, mac, tag})) AES-256-CBC wire format.
    let created = create!(CompatEncryptedRecord {
        api_key: "sk-ant-rust-roundtrip".to_string(),
        user_info: (StudentUserInfo {
            nim: "202301099".to_string(),
            nama: "Siti Aminah".to_string(),
            roles: vec!["student".to_string()],
        }),
    })
    .await
    .expect("create Rust encrypted row");

    let created_id = created.id;
    let row = db::query!("SELECT api_key FROM compat_encrypted_records WHERE id = {created_id}")
        .select_one()
        .await
        .expect("fetch raw ciphertext")
        .expect("row exists");
    let raw_payload: String = row.try_get("api_key").expect("api_key column");

    let json_bytes = BASE64
        .decode(raw_payload.as_bytes())
        .expect("outer payload is standard base64");
    let envelope: Value = serde_json::from_slice(&json_bytes).expect("envelope is JSON");
    assert!(envelope["iv"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(envelope["value"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(
        envelope["mac"]
            .as_str()
            .is_some_and(|mac| mac.len() == 64 && mac.chars().all(|c| c.is_ascii_hexdigit()))
    );
    assert_eq!(envelope["tag"], "");
    assert_eq!(
        crypt::decrypt_string(&raw_payload).expect("round-trip decrypt"),
        "sk-ant-rust-roundtrip"
    );
}

#[laravel::test(app = rotated_key_app)]
async fn encrypted_model_column_supports_app_previous_keys(_app: Application) {
    db::query!(
        "CREATE TABLE compat_encrypted_records (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            api_key TEXT NOT NULL,
            user_info TEXT NOT NULL
        )"
    )
    .statement()
    .await
    .expect("create compat table");

    let row_id = 1_i64;
    db::query!(
        "INSERT INTO compat_encrypted_records (id, api_key, user_info) VALUES ({row_id}, {PHP_ENCRYPTED_STRING}, {PHP_ENCRYPTED_ARRAY})"
    )
    .insert()
    .await
    .expect("insert PHP ciphertext row");

    let loaded = CompatEncryptedRecord::find(1_i64)
        .await
        .expect("query succeeds")
        .expect("row exists");
    assert_eq!(&*loaded.api_key, "AIzaSyTestKey-wecic-12345");
    assert!(loaded.api_key.uses_previous_key());
    assert!(loaded.user_info.uses_previous_key());
}

#[laravel::test(app = compat_app)]
async fn sanctum_sha256_token_verification_matches_php_wecic(app: Application) {
    let sanctum = app.config().section::<SanctumConfig>();
    assert_eq!(sanctum.token_prefix, "mycic_");

    let parsed = ParsedSanctumToken::parse(PHP_SANCTUM_BEARER).expect("valid Sanctum bearer");
    assert_eq!(parsed.id, Some(42));
    assert!(parsed.plain_text.starts_with(&sanctum.token_prefix));
    assert_eq!(parsed.token_hash(), PHP_SANCTUM_STORED_HASH);
    assert!(parsed.matches_stored_hash(PHP_SANCTUM_STORED_HASH));

    // Tampered token or mismatched hash must fail verification.
    let tampered =
        ParsedSanctumToken::parse("42|mycic_40charRandomSanctumPlaintextToken0002").unwrap();
    assert!(!tampered.matches_stored_hash(PHP_SANCTUM_STORED_HASH));

    // Unprefixed lookup without `<id>|` matches Sanctum's `PersonalAccessToken::findToken()`.
    let legacy = ParsedSanctumToken::parse("mycic_40charRandomSanctumPlaintextToken0001")
        .expect("raw plaintext token parses");
    assert_eq!(legacy.id, None);
    assert_eq!(
        hash_sanctum_token(legacy.plain_text),
        PHP_SANCTUM_STORED_HASH
    );

    // Invalid bearer formats are rejected cleanly.
    assert!(ParsedSanctumToken::parse("").is_none());
    assert!(ParsedSanctumToken::parse("0|mycic_abc").is_none());
    assert!(ParsedSanctumToken::parse("-5|mycic_abc").is_none());
    assert!(ParsedSanctumToken::parse("abc|mycic_abc").is_none());
    assert!(ParsedSanctumToken::parse("42|").is_none());
}

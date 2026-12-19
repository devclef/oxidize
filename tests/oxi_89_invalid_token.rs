/// Integration tests for GitHub issue #89: a Firefly III token that is not
/// a valid HTTP header value (newlines, control characters) must be
/// rejected before it is saved, and the connection test must answer with
/// an error instead of panicking in `HeaderValue::from_str(..).unwrap()`.
///
/// - PATCH /api/settings with a token containing `\n`: 400, saved token unchanged
/// - PATCH /api/settings with a token containing `\u{1}`: 400, saved token unchanged
/// - POST /api/settings/test-firefly with such a token: error response, no panic
#[cfg(test)]
mod tests {
    use actix_web::test as awt;
    use actix_web::{web, App};
    use oxidize::client::FireflyClient;
    use oxidize::config::{Config, FireflyUrl};
    use oxidize::handlers::settings::{test_firefly_api, update_settings_api};
    use oxidize::models::settings::Settings;
    use oxidize::storage::Storage;
    use serde_json::json;
    use std::sync::{LazyLock, Once, OnceLock};

    /// The valid token seeded before each PATCH test tries an invalid one.
    const SAVED_TOKEN: &str = "fake_saved_token_9999";

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide OnceLock, so `init_data_dir` only takes effect on the
    /// first call. The `TempDir` lives in a static so it outlives every
    /// test (the harness drops nothing at process exit, so the directory
    /// stays in /tmp like the other test databases).
    static TEMP_DIR: OnceLock<tempfile::TempDir> = OnceLock::new();

    /// The two PATCH tests share the one settings row in the shared
    /// database, so they hold this lock and run one at a time.
    static DB_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// Initialize the storage layer once per test binary (see TEMP_DIR).
    fn init_storage_once() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let dir = TEMP_DIR.get_or_init(|| tempfile::tempdir().expect("create temp dir"));
            oxidize::storage::init_data_dir(dir.path().to_string_lossy().into_owned());
        });
    }

    fn make_test_config() -> Config {
        Config {
            firefly_url: FireflyUrl::validate("http://127.0.0.1:1".to_string()).unwrap(),
            firefly_token: "test_token".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8080,
            account_types: vec!["asset".to_string()],
            auto_fetch_accounts: false,
            data_dir: "/tmp".to_string(),
            cache_ttl: 300,
            firefly_timeout: 60,
            time_ranges: vec!["30d".to_string()],
            default_time_range: "30d".to_string(),
        }
    }

    macro_rules! build_service {
        () => {{
            init_storage_once();
            awt::init_service(
                App::new()
                    .app_data(web::Data::new(
                        FireflyClient::new(make_test_config()).unwrap(),
                    ))
                    .app_data(web::Data::new(make_test_config()))
                    .service(update_settings_api)
                    .service(test_firefly_api),
            )
            .await
        }};
    }

    /// Seed the shared settings row with a known valid token, so a
    /// rejected PATCH has something to be checked against.
    fn seed_saved_token() {
        let settings = Settings {
            firefly_token: Some(SAVED_TOKEN.to_string()),
            ..Default::default()
        };
        Storage::save_settings(&settings).expect("seed settings");
    }

    /// Read the saved settings back and assert the token was not touched.
    fn assert_saved_token_unchanged() {
        let current = Storage::get_settings().expect("read settings back");
        assert_eq!(
            current.firefly_token.as_deref(),
            Some(SAVED_TOKEN),
            "a rejected PATCH must not change the saved token"
        );
    }

    #[tokio::test]
    async fn patch_settings_rejects_token_with_newline() {
        let _guard = DB_LOCK.lock().await;
        let service = build_service!();
        seed_saved_token();

        // A newline inside the token would let a client inject extra
        // headers when it is sent verbatim in the Authorization header.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_token": "fake\nbad_token" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            400,
            "a token with a newline must be rejected with 400"
        );

        let raw = awt::read_body(resp).await;
        let text = String::from_utf8_lossy(&raw).to_string();
        assert!(
            !text.contains("bad_token"),
            "the error response must not echo the token: {text}"
        );

        assert_saved_token_unchanged();
    }

    #[tokio::test]
    async fn patch_settings_rejects_token_with_control_char() {
        let _guard = DB_LOCK.lock().await;
        let service = build_service!();
        seed_saved_token();

        // Control characters are not valid in an HTTP header value either.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_token": "fake\u{1}bad_token" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            400,
            "a token with a control character must be rejected with 400"
        );

        let raw = awt::read_body(resp).await;
        let text = String::from_utf8_lossy(&raw).to_string();
        assert!(
            !text.contains("bad_token"),
            "the error response must not echo the token: {text}"
        );

        assert_saved_token_unchanged();
    }

    #[tokio::test]
    async fn test_firefly_with_invalid_token_returns_error_not_panic() {
        init_storage_once();
        let mut server = mockito::Server::new_async().await;

        // If an invalid token were ever sent, this mock would answer 200
        // and the test would fail on `ok`: the token must be rejected
        // before any request leaves the server.
        let _mock = server
            .mock("GET", "/v1/accounts")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let service = build_service!();

        for bad in ["fake\nbad_token", "fake\u{1}bad_token"] {
            let resp = awt::call_service(
                &service,
                awt::TestRequest::post()
                    .uri("/api/settings/test-firefly")
                    .insert_header(("content-type", "application/json"))
                    .set_payload(json!({ "url": server.url(), "token": bad }).to_string())
                    .to_request(),
            )
            .await;
            assert_eq!(
                resp.status(),
                200,
                "the handler must answer with an error, not panic"
            );

            let raw = awt::read_body(resp).await;
            let text = String::from_utf8_lossy(&raw).to_string();
            let body: serde_json::Value = serde_json::from_str(&text).expect("json body");
            assert_eq!(
                body["ok"],
                json!(false),
                "an invalid token must fail the connection test: {text}"
            );
            assert!(
                !text.contains("bad_token"),
                "the error response must not echo the token: {text}"
            );
        }
    }
}

/// Integration tests for GitHub issue #110: a feature that is switched off
/// answers its page route with a small standalone HTML page (404) instead of
/// an empty body, while its JSON API keeps returning a JSON 404.
///
/// The tests share one isolated temp database (`DATA_DIR` is a process-wide
/// `OnceLock`). Tests that read or write the settings row hold `DB_LOCK` and
/// rewrite the full settings object first, so they neither race nor inherit
/// state from one another.
#[cfg(test)]
mod tests {
    use actix_web::body::to_bytes;
    use actix_web::http::{header::CONTENT_TYPE, StatusCode};
    use actix_web::test as awt;
    use actix_web::{web, App};
    use oxidize::client::FireflyClient;
    use oxidize::config::{Config, FireflyUrl};
    use oxidize::handlers::avg_cost::avg_cost_page;
    use oxidize::handlers::budget_comparison::budget_comparison;
    use oxidize::handlers::feature_disabled_page;
    use oxidize::handlers::label::labels_page;
    use oxidize::handlers::reimbursement::reimbursements_page;
    use oxidize::handlers::summary::{get_month_summary_api, summary_page};
    use oxidize::models::Settings;
    use oxidize::storage::Storage;
    use serde_json::json;
    use std::sync::{LazyLock, Once, OnceLock};

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide OnceLock, so `init_data_dir` only takes effect on the
    /// first call. The `TempDir` lives in a static so it outlives every test.
    static TEMP_DIR: OnceLock<tempfile::TempDir> = OnceLock::new();

    /// Page tests share the one settings row, so they run one at a time.
    static DB_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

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

    /// Save a complete, known settings object: every feature on except the
    /// one under test. Rewriting all keys also clears state left by a
    /// previous test in this binary.
    fn save_settings_with(disabled: &str) {
        let settings = Settings {
            monthly_summary_enabled: disabled != "monthly_summary",
            reimbursements_enabled: disabled != "reimbursements",
            budget_comparison_enabled: disabled != "budget_comparison",
            avg_cost_enabled: disabled != "avg_cost",
            labels_enabled: disabled != "labels",
            ..Default::default()
        };
        Storage::save_settings(&settings).expect("save settings");
    }

    macro_rules! build_pages_service {
        () => {{
            init_storage_once();
            awt::init_service(
                App::new()
                    .app_data(web::Data::new(
                        FireflyClient::new(make_test_config()).unwrap(),
                    ))
                    .app_data(web::Data::new(make_test_config()))
                    .service(summary_page)
                    .service(get_month_summary_api)
                    .service(budget_comparison)
                    .service(avg_cost_page)
                    .service(reimbursements_page)
                    .service(labels_page),
            )
            .await
        }};
    }

    /// Fetch one page and assert the shared disabled-feature contract:
    /// 404, `text/html`, the settings link and the feature's own name.
    macro_rules! assert_disabled_page {
        ($service:expr, $uri:expr, $feature_name:expr) => {{
            let uri = $uri;
            let resp =
                awt::call_service($service, awt::TestRequest::get().uri(uri).to_request()).await;

            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri} must 404");
            assert_eq!(
                resp.headers().get(CONTENT_TYPE).unwrap(),
                "text/html; charset=utf-8",
                "{uri} must answer with HTML"
            );

            let body = to_bytes(resp.into_body()).await.unwrap();
            let html = std::str::from_utf8(&body).unwrap();
            assert!(
                html.contains(r#"<a href="/settings">"#),
                "{uri} must link to settings"
            );
            assert!(
                html.contains(&format!("<h1>{} is switched off</h1>", $feature_name)),
                "{uri} must name its feature"
            );
        }};
    }

    #[tokio::test]
    async fn disabled_pages_return_the_html_page() {
        let _guard = DB_LOCK.lock().await;
        let service = build_pages_service!();

        for (key, uri, name) in [
            ("monthly_summary", "/summary", "Monthly Summary"),
            (
                "budget_comparison",
                "/budget-comparison",
                "Budget Comparison",
            ),
            ("avg_cost", "/avg-cost", "Avg Cost"),
            ("reimbursements", "/reimbursements", "Reimbursements"),
            ("labels", "/labels", "Spending Labels"),
        ] {
            save_settings_with(key);
            assert_disabled_page!(&service, uri, name);
        }
    }

    #[tokio::test]
    async fn disabled_monthly_summary_api_keeps_json_404() {
        let _guard = DB_LOCK.lock().await;
        let service = build_pages_service!();
        save_settings_with("monthly_summary");

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/summary/month")
                .to_request(),
        )
        .await;

        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(
            resp.headers()
                .get(CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("application/json"),
            "the API must keep answering with JSON"
        );
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(
            body,
            json!({"message": "Monthly Summary is disabled. Enable it under Settings."})
        );
    }

    /// A feature name is HTML too: it must be escaped before it is placed
    /// in the page, so a name full of metacharacters cannot inject markup.
    #[actix_web::test]
    async fn feature_name_with_html_metacharacters_is_escaped() {
        let name = r#"<script>alert("x")</script> & 'summary'"#;
        let response = feature_disabled_page(name);

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );

        let body = to_bytes(response.into_body()).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains(
            "<h1>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;summary&#39; is switched off</h1>"
        ));
        assert!(!html.contains("<h1><script>"));
    }
}

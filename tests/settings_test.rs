/// Tests for the runtime Settings feature (/settings page + /api/settings)
/// and the feature on/off switches (Monthly Summary off by default; Sankey
/// Flow, Reimbursements, Budget Comparison and Avg Cost on by default):
/// - defaults
/// - pure nav-stripping helpers
/// - route registration in main.rs
/// - end-to-end: disabled features 404 with nav links hidden, PATCH
///   toggles features on/off (pages served again, nav links restored)
/// - end-to-end token handling: the Firefly token is never returned, an
///   unrelated or empty PATCH keeps the saved token, firefly_token_clear
///   reverts to the env token, and test-firefly uses the effective token
#[cfg(test)]
mod tests {
    use actix_web::test as awt;
    use actix_web::{web, App};

    use oxidize::client::FireflyClient;
    use oxidize::config::{Config, FireflyUrl};
    use oxidize::handlers::account::get_budget_comparison;
    use oxidize::handlers::avg_cost::{avg_cost_page, get_avg_cost};
    use oxidize::handlers::budget_comparison::budget_comparison;
    use oxidize::handlers::index::index;
    use oxidize::handlers::reimbursement::{get_reimbursements_summary_api, reimbursements_page};
    use oxidize::handlers::sankey::{get_sankey_flows, sankey_page};
    use oxidize::handlers::settings::{
        get_settings_api, settings_page, test_firefly_api, update_settings_api,
    };
    use oxidize::handlers::summary::{get_month_summary_api, summary_page};
    use oxidize::handlers::{strip_nav_link, strip_summary_nav};
    use oxidize::models::settings::SettingsResponse;
    use oxidize::models::{Settings, SettingsUpdate};
    use oxidize::storage::Storage;
    use serde_json::json;
    use std::sync::Once;

    /// Initialize the storage layer once per test binary (DATA_DIR is a
    /// process-wide OnceLock, so all tests here share one temp database).
    fn init_storage_once() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let dir = format!("/tmp/oxidize-settings-test-{}", std::process::id());
            let _ = std::fs::remove_dir_all(&dir);
            oxidize::storage::init_data_dir(dir);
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
                    .service(settings_page)
                    .service(get_settings_api)
                    .service(update_settings_api)
                    .service(test_firefly_api)
                    .service(summary_page)
                    .service(get_month_summary_api)
                    .service(sankey_page)
                    .service(get_sankey_flows)
                    .service(reimbursements_page)
                    .service(get_reimbursements_summary_api)
                    .service(budget_comparison)
                    .service(get_budget_comparison)
                    .service(avg_cost_page)
                    .service(get_avg_cost)
                    .route("/", web::get().to(index)),
            )
            .await
        }};
    }

    // ── Defaults & pure helpers ─────────────────────────────────────────

    #[test]
    fn test_monthly_summary_disabled_by_default() {
        let s = Settings::default();
        assert!(!s.monthly_summary_enabled);
    }

    #[test]
    fn test_optional_pages_enabled_by_default() {
        let s = Settings::default();
        assert!(s.reimbursements_enabled);
        assert!(s.budget_comparison_enabled);
        assert!(s.avg_cost_enabled);

        // And the same defaults apply to rows with missing keys.
        let empty = std::collections::HashMap::new();
        let s = Settings::from_rows(&empty);
        assert!(s.reimbursements_enabled);
        assert!(s.budget_comparison_enabled);
        assert!(s.avg_cost_enabled);
        assert!(!s.monthly_summary_enabled);
    }

    #[test]
    fn test_settings_update_applies_only_provided_fields() {
        let mut s = Settings {
            monthly_summary_enabled: false,
            ..Default::default()
        };
        SettingsUpdate::default().apply(&mut s);
        assert!(!s.monthly_summary_enabled, "empty update must be a no-op");
        assert!(s.reimbursements_enabled, "empty update must be a no-op");

        SettingsUpdate {
            monthly_summary_enabled: Some(true),
            avg_cost_enabled: Some(false),
            ..Default::default()
        }
        .apply(&mut s);
        assert!(s.monthly_summary_enabled);
        assert!(!s.avg_cost_enabled);
        assert!(
            s.reimbursements_enabled,
            "unprovided fields must stay untouched"
        );
    }

    #[test]
    fn test_settings_update_token_missing_or_empty_keeps_saved_token() {
        let mut s = Settings {
            firefly_token: Some("fake_saved_token_9999".to_string()),
            ..Default::default()
        };

        // A missing firefly_token key leaves the saved token unchanged.
        SettingsUpdate::default().apply(&mut s);
        assert_eq!(s.firefly_token.as_deref(), Some("fake_saved_token_9999"));

        // An empty (or whitespace-only) value also leaves it unchanged:
        // the settings page loads the token field empty, so saving other
        // settings must not wipe the token.
        for value in ["", "   "] {
            SettingsUpdate {
                firefly_token: Some(value.to_string()),
                ..Default::default()
            }
            .apply(&mut s);
            assert_eq!(
                s.firefly_token.as_deref(),
                Some("fake_saved_token_9999"),
                "an empty firefly_token must not clear the saved token"
            );
        }
    }

    #[test]
    fn test_settings_update_token_set_and_clear() {
        let mut s = Settings {
            firefly_token: Some("fake_saved_token_9999".to_string()),
            ..Default::default()
        };

        // A non-empty value is trimmed and saved.
        SettingsUpdate {
            firefly_token: Some("  fake_new_token_5678  ".to_string()),
            ..Default::default()
        }
        .apply(&mut s);
        assert_eq!(s.firefly_token.as_deref(), Some("fake_new_token_5678"));

        // firefly_token_clear: false changes nothing.
        SettingsUpdate {
            firefly_token_clear: Some(false),
            ..Default::default()
        }
        .apply(&mut s);
        assert_eq!(s.firefly_token.as_deref(), Some("fake_new_token_5678"));

        // firefly_token_clear: true reverts to the env value (not saved).
        SettingsUpdate {
            firefly_token_clear: Some(true),
            ..Default::default()
        }
        .apply(&mut s);
        assert_eq!(s.firefly_token, None);
    }

    #[test]
    fn test_settings_response_token_set_and_hint() {
        let mut config = make_test_config();

        // Unset everywhere: no token in effect.
        config.firefly_token = String::new();
        let resp = SettingsResponse::new(&Settings::default(), &config);
        assert!(!resp.firefly_token_set);
        assert_eq!(resp.firefly_token_hint, None);

        // Saved token under 12 characters: set, but no hint.
        let saved = Settings {
            firefly_token: Some("short_fake".to_string()),
            ..Default::default()
        };
        let resp = SettingsResponse::new(&saved, &config);
        assert!(resp.firefly_token_set);
        assert_eq!(resp.firefly_token_hint, None);

        // Saved token of 12+ characters: hint = last 4 characters.
        let saved = Settings {
            firefly_token: Some("fake_saved_token_1234".to_string()),
            ..Default::default()
        };
        let resp = SettingsResponse::new(&saved, &config);
        assert!(resp.firefly_token_set);
        assert_eq!(resp.firefly_token_hint.as_deref(), Some("1234"));

        // Exactly 12 characters still gets a hint.
        let saved = Settings {
            firefly_token: Some("abcdefghijkl".to_string()),
            ..Default::default()
        };
        let resp = SettingsResponse::new(&saved, &config);
        assert_eq!(resp.firefly_token_hint.as_deref(), Some("ijkl"));

        // With no saved token, the env token drives set/hint ...
        config.firefly_token = "fake_env_token_9999".to_string();
        let resp = SettingsResponse::new(&Settings::default(), &config);
        assert!(resp.firefly_token_set);
        assert_eq!(resp.firefly_token_hint.as_deref(), Some("9999"));

        // ... and the serialised response never contains the token itself.
        let text = serde_json::to_string(&resp).unwrap();
        assert!(!text.contains("fake_env_token_9999"));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value.get("firefly_token").is_none());
        assert_eq!(value["firefly_token_set"], json!(true));
        assert_eq!(value["firefly_token_hint"], json!("9999"));
    }

    #[test]
    fn test_settings_rows_roundtrip_and_defaults() {
        let rows = Settings {
            monthly_summary_enabled: true,
            reimbursements_enabled: false,
            ..Default::default()
        }
        .to_rows();
        assert_eq!(
            rows.get("monthly_summary_enabled").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            rows.get("reimbursements_enabled").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            rows.get("avg_cost_enabled").map(String::as_str),
            Some("true")
        );

        let parsed = Settings::from_rows(&rows);
        assert!(parsed.monthly_summary_enabled);
        assert!(!parsed.reimbursements_enabled);
        assert!(parsed.budget_comparison_enabled);
        assert!(parsed.avg_cost_enabled);

        // Missing keys fall back to defaults.
        assert!(!Settings::from_rows(&std::collections::HashMap::new()).monthly_summary_enabled);
        assert!(
            Settings::from_rows(
                &[("monthly_summary_enabled".to_string(), "1".to_string())]
                    .into_iter()
                    .collect()
            )
            .monthly_summary_enabled
        );
    }

    #[test]
    fn test_strip_summary_nav_removes_both_variants() {
        let html = "<nav>\
            <a href=\"/\">Widget Builder</a>\
            <a href=\"/summary\">Monthly Summary</a>\
            <a href=\"/settings\">Settings</a></nav>";
        let out = strip_summary_nav(html);
        assert!(!out.contains("/summary"));
        assert!(out.contains("/settings"));
        assert!(out.contains("Widget Builder"));

        // The "active" variant is stripped too.
        let active = "<a href=\"/summary\" class=\"active\">Monthly Summary</a>";
        assert_eq!(strip_summary_nav(active), "");
    }

    #[test]
    fn test_strip_nav_link_removes_both_variants() {
        let html = "<nav>\
            <a href=\"/sankey\">Sankey Flow</a>\
            <a href=\"/reimbursements\" class=\"active\">Reimbursements</a>\
            <a href=\"/budget-comparison\">Budget Comparison</a>\
            <a href=\"/avg-cost\">Avg Cost</a>\
            <a href=\"/dashboard\">Dashboard</a></nav>";

        let out = strip_nav_link(html, "/sankey", "Sankey Flow");
        assert!(!out.contains("/sankey"));
        assert!(out.contains("/reimbursements"));
        assert!(out.contains("/dashboard"));

        let out = strip_nav_link(&out, "/budget-comparison", "Budget Comparison");
        assert!(!out.contains("/budget-comparison"));

        let out = strip_nav_link(&out, "/avg-cost", "Avg Cost");
        assert!(!out.contains("/avg-cost"));

        // The "active" variant is stripped too.
        let active = "<a href=\"/reimbursements\" class=\"active\">Reimbursements</a>";
        assert_eq!(
            strip_nav_link(active, "/reimbursements", "Reimbursements"),
            ""
        );

        // Unknown links are left untouched.
        assert_eq!(
            strip_nav_link("<a href=\"/x\">Y</a>", "/x", "Other"),
            "<a href=\"/x\">Y</a>"
        );
    }

    // ── Env-moved settings: rows, overrides, validation ────────────────

    fn rows_with(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn test_env_moved_fields_rows_roundtrip() {
        let s = Settings {
            firefly_url: Some("https://firefly.example.com/api".to_string()),
            firefly_token: Some("tok".to_string()),
            account_types: Some(vec!["asset".to_string(), "cash".to_string()]),
            auto_fetch_accounts: Some(true),
            cache_ttl: Some(120),
            time_ranges: Some(vec!["7d".to_string(), "14d".to_string()]),
            default_time_range: Some("14d".to_string()),
            ..Default::default()
        };

        let parsed = Settings::from_rows(&s.to_rows());
        assert_eq!(
            parsed.firefly_url.as_deref(),
            Some("https://firefly.example.com/api")
        );
        assert_eq!(parsed.firefly_token.as_deref(), Some("tok"));
        assert_eq!(
            parsed.account_types.as_deref(),
            Some(vec!["asset".to_string(), "cash".to_string()]).as_deref()
        );
        assert_eq!(parsed.auto_fetch_accounts, Some(true));
        assert_eq!(parsed.cache_ttl, Some(120));
        assert_eq!(
            parsed.time_ranges.as_deref(),
            Some(vec!["7d".to_string(), "14d".to_string()]).as_deref()
        );
        assert_eq!(parsed.default_time_range.as_deref(), Some("14d"));

        // Unset fields store empty strings and parse back to None (i.e.
        // "use the server environment value").
        let parsed = Settings::from_rows(&Settings::default().to_rows());
        assert_eq!(parsed.firefly_url, None);
        assert_eq!(parsed.firefly_token, None);
        assert_eq!(parsed.account_types, None);
        assert_eq!(parsed.auto_fetch_accounts, None);
        assert_eq!(parsed.cache_ttl, None);
        assert_eq!(parsed.time_ranges, None);
        assert_eq!(parsed.default_time_range, None);

        // auto_fetch_accounts stores an explicit false (not "unset").
        let rows = rows_with(&[("auto_fetch_accounts", "false")]);
        assert_eq!(Settings::from_rows(&rows).auto_fetch_accounts, Some(false));
    }

    #[test]
    fn test_with_settings_layers_overrides_onto_env() {
        let config = make_test_config();
        let s = Settings {
            firefly_url: Some("https://firefly.example.com/api".to_string()),
            auto_fetch_accounts: Some(true),
            cache_ttl: Some(120),
            ..Default::default()
        };

        let eff = config.with_settings(&s);
        assert_eq!(eff.firefly_url.as_str(), "https://firefly.example.com/api");
        assert!(eff.auto_fetch_accounts);
        assert_eq!(eff.cache_ttl, 120);
        // Unset fields keep the env values.
        assert_eq!(eff.firefly_token, "test_token");
        assert_eq!(eff.account_types, vec!["asset".to_string()]);
        assert_eq!(eff.time_ranges, vec!["30d".to_string()]);
        assert_eq!(eff.default_time_range, "30d");

        // An invalid saved URL never breaks the server: it falls back.
        let bad = Settings {
            firefly_url: Some("not a url".to_string()),
            ..Default::default()
        };
        let eff = make_test_config().with_settings(&bad);
        assert_eq!(eff.firefly_url.as_str(), "http://127.0.0.1:1");
    }

    #[test]
    fn test_update_validation_rejects_bad_values() {
        let config = make_test_config(); // url http://127.0.0.1:1, ranges [30d], default 30d
        let current = Settings::default();

        // Invalid Firefly URL.
        let bad = SettingsUpdate {
            firefly_url: Some("ftp://example.com".to_string()),
            ..Default::default()
        };
        assert!(bad.validate(&current, &config).is_err());

        // Empty URL is a valid "clear" operation.
        let clear = SettingsUpdate {
            firefly_url: Some("".to_string()),
            ..Default::default()
        };
        assert!(clear.validate(&current, &config).is_ok());

        // Unknown account type.
        let bad = SettingsUpdate {
            account_types: Some(vec!["asset".to_string(), "cryptocurrency".to_string()]),
            ..Default::default()
        };
        assert!(bad.validate(&current, &config).is_err());

        // Out-of-range TTL (0 = "keep env default" is allowed).
        let bad = SettingsUpdate {
            cache_ttl: Some(40_000_000),
            ..Default::default()
        };
        assert!(bad.validate(&current, &config).is_err());
        let ok = SettingsUpdate {
            cache_ttl: Some(0),
            ..Default::default()
        };
        assert!(ok.validate(&current, &config).is_ok());

        // Default range must be one of the ranges.
        let bad = SettingsUpdate {
            default_time_range: Some("7d".to_string()),
            ..Default::default()
        };
        assert!(bad.validate(&current, &config).is_err());

        // Changing the range list away from the current default is rejected
        // until a new default is picked.
        let bad = SettingsUpdate {
            time_ranges: Some(vec!["7d".to_string(), "14d".to_string()]),
            ..Default::default()
        };
        assert!(bad.validate(&current, &config).is_err());

        // ...but providing the new default in the same update works.
        let ok = SettingsUpdate {
            time_ranges: Some(vec!["7d".to_string(), "14d".to_string()]),
            default_time_range: Some("14d".to_string()),
            ..Default::default()
        };
        assert!(ok.validate(&current, &config).is_ok());
    }

    // ── Route registration ──────────────────────────────────────────────

    #[test]
    fn test_settings_routes_registered_in_main() {
        let main_rs = include_str!("../src/main.rs");
        assert!(
            main_rs.contains("settings_page"),
            "settings page route should be registered"
        );
        assert!(
            main_rs.contains("get_settings_api"),
            "GET /api/settings should be registered"
        );
        assert!(
            main_rs.contains("update_settings_api"),
            "PATCH /api/settings should be registered"
        );
    }

    // ── End-to-end gating ───────────────────────────────────────────────

    /// One test drives the whole sequence so the shared settings row is
    /// never mutated by parallel tests.
    #[tokio::test]
    async fn test_feature_gating_end_to_end() {
        // Mocked Firefly III for the test-firefly acceptance steps below.
        let mut server = mockito::Server::new_async().await;
        let service = build_service!();

        // Start from the default state: monthly summary disabled, all other
        // optional pages enabled.
        init_storage_once();
        assert!(Storage::save_settings(&Settings::default()).is_ok());

        // 1) Defaults: API reports monthly=false and the four pages enabled;
        //    /summary 404s while the other pages are served.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/api/settings").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["monthly_summary_enabled"], json!(false));
        assert!(
            body.get("sankey_enabled").is_none(),
            "the Sankey Flow page (and its toggle) is gone"
        );
        assert_eq!(body["reimbursements_enabled"], json!(true));
        assert_eq!(body["budget_comparison_enabled"], json!(true));
        assert_eq!(body["avg_cost_enabled"], json!(true));

        // The Firefly token never leaves the server: no `firefly_token`
        // key, only the set/hint metadata. The env token ("test_token")
        // counts as set but is too short for a hint.
        assert!(
            body.get("firefly_token").is_none(),
            "the API must not return the Firefly token"
        );
        assert_eq!(
            body["firefly_token_set"],
            json!(true),
            "the env token counts as set"
        );
        assert!(
            body["firefly_token_hint"].is_null(),
            "the 10-character env token is too short for a hint"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/summary").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 404, "summary page must 404 while disabled");

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/summary/month")
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 404, "summary API must 404 while disabled");

        for (uri, what) in [
            ("/reimbursements", "reimbursements page"),
            ("/budget-comparison", "budget comparison page"),
            ("/avg-cost", "avg cost page"),
        ] {
            let resp =
                awt::call_service(&service, awt::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(resp.status(), 200, "{what} must be served by default");
        }

        // The retired Sankey Flow page sends old bookmarks to the Widget
        // Builder, where sankey widgets are built now.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/sankey").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 302);
        assert_eq!(resp.headers().get("location").unwrap(), "/");

        let resp = awt::call_service(&service, awt::TestRequest::get().uri("/").to_request()).await;
        assert_eq!(resp.status(), 200);
        let body = awt::read_body(resp).await;
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            !html.contains("Monthly Summary</a>"),
            "nav link must be hidden while disabled"
        );
        assert!(
            !html.contains("Sankey Flow</a>") && !html.contains("href=\"/sankey\""),
            "the sankey tab is gone"
        );
        assert!(
            html.contains("Reimbursements</a>"),
            "reimbursements nav link visible by default"
        );
        assert!(
            html.contains("Budget Comparison</a>"),
            "budget comparison nav link visible by default"
        );
        assert!(
            html.contains("Avg Cost</a>"),
            "avg cost nav link visible by default"
        );
        assert!(
            html.contains("Settings</a>"),
            "settings nav link must exist"
        );

        // The settings page itself must be reachable while disabled.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/settings").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body = awt::read_body(resp).await;
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            html.contains("Beta"),
            "settings page must carry the beta warning"
        );
        assert!(
            !html.contains("Monthly Summary</a>"),
            "summary nav link must be hidden on the settings page while disabled"
        );
        assert!(
            html.contains("monthly-summary-toggle"),
            "settings page must offer a monthly summary toggle"
        );
        assert!(
            !html.contains("sankey-toggle"),
            "the retired Sankey Flow page has no toggle"
        );
        assert!(
            html.contains("reimbursements-toggle"),
            "settings page must offer a reimbursements toggle"
        );
        assert!(
            html.contains("budget-comparison-toggle"),
            "settings page must offer a budget comparison toggle"
        );
        assert!(
            html.contains("avg-cost-toggle"),
            "settings page must offer an avg cost toggle"
        );

        // 2) Enable the monthly summary via PATCH.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "monthly_summary_enabled": true }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["monthly_summary_enabled"], json!(true));

        // 3) Enabled: page and API are served again, nav link restored.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/summary").to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            200,
            "summary page must be served when enabled"
        );
        let body = awt::read_body(resp).await;
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            html.contains("Monthly Summary</a>"),
            "nav link must be back when enabled"
        );

        let resp = awt::call_service(&service, awt::TestRequest::get().uri("/").to_request()).await;
        let body = awt::read_body(resp).await;
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Monthly Summary</a>"));

        // 4) PATCH with an empty body is a no-op (nothing reverts).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload("{}")
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["monthly_summary_enabled"], json!(true));
        assert_eq!(body["reimbursements_enabled"], json!(true));

        // 5) Disable the three default-on page features at once (a stale
        //    sankey_enabled key from older clients is ignored).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(
                    json!({
                        "sankey_enabled": false,
                        "reimbursements_enabled": false,
                        "budget_comparison_enabled": false,
                        "avg_cost_enabled": false
                    })
                    .to_string(),
                )
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert!(body.get("sankey_enabled").is_none());
        assert_eq!(body["reimbursements_enabled"], json!(false));
        assert_eq!(body["budget_comparison_enabled"], json!(false));
        assert_eq!(body["avg_cost_enabled"], json!(false));

        for (uri, what) in [
            ("/reimbursements", "reimbursements page"),
            ("/budget-comparison", "budget comparison page"),
            ("/avg-cost", "avg cost page"),
        ] {
            let resp =
                awt::call_service(&service, awt::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(resp.status(), 404, "{what} must 404 while disabled");
        }

        // The pages' own APIs 404 as well.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/reimbursements/summary")
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            404,
            "reimbursements API must 404 while disabled"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/budgets/comparison")
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            404,
            "budget comparison API must 404 while disabled"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/budgets/avg-cost")
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 404, "avg cost API must 404 while disabled");

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get()
                .uri("/api/sankey/flows")
                .to_request(),
        )
        .await;
        assert_ne!(
            resp.status(),
            404,
            "sankey flows API is always available (widgets + builder preview)"
        );

        // Nav links are hidden everywhere (incl. the settings page) while
        // the features are off; the enabled ones stay visible.
        for uri in ["/", "/settings"] {
            let resp =
                awt::call_service(&service, awt::TestRequest::get().uri(uri).to_request()).await;
            let body = awt::read_body(resp).await;
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(
                !html.contains("Reimbursements</a>"),
                "reimbursements nav link hidden"
            );
            assert!(
                !html.contains("Budget Comparison</a>"),
                "budget comparison nav link hidden"
            );
            assert!(!html.contains("Avg Cost</a>"), "avg cost nav link hidden");
            assert!(
                html.contains("Monthly Summary</a>"),
                "enabled monthly summary link stays visible"
            );
            assert!(
                html.contains("Settings</a>"),
                "settings nav link must exist"
            );
        }

        // 6) Re-enable the three features: pages and APIs are served again.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(
                    json!({
                        "reimbursements_enabled": true,
                        "budget_comparison_enabled": true,
                        "avg_cost_enabled": true
                    })
                    .to_string(),
                )
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);

        for (uri, what) in [
            ("/reimbursements", "reimbursements page"),
            ("/budget-comparison", "budget comparison page"),
            ("/avg-cost", "avg cost page"),
        ] {
            let resp =
                awt::call_service(&service, awt::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(
                resp.status(),
                200,
                "{what} must be served again when re-enabled"
            );
        }

        let resp = awt::call_service(&service, awt::TestRequest::get().uri("/").to_request()).await;
        let body = awt::read_body(resp).await;
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Reimbursements</a>"));
        assert!(html.contains("Budget Comparison</a>"));
        assert!(html.contains("Avg Cost</a>"));

        // 7) Env-moved settings: the Firefly connection can be overridden
        //    from the settings page. The saved token is at least 12
        //    characters so its hint ("9999") can later prove the revert
        //    to the env value.
        let saved_token = "fake_saved_token_9999";
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(
                    json!({
                        "firefly_url": "https://firefly.example.com/api",
                        "firefly_token": saved_token
                    })
                    .to_string(),
                )
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the PATCH response must not contain the token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            body["firefly_url"],
            json!("https://firefly.example.com/api")
        );
        assert!(
            body.get("firefly_token").is_none(),
            "the PATCH response must not return the Firefly token"
        );
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(body["firefly_token_hint"], json!("9999"));

        // The response also carries the form metadata.
        assert!(body["account_type_options"].as_array().unwrap().len() == 5);
        assert_eq!(body["server"]["host"], json!("127.0.0.1"));
        assert_eq!(body["server"]["port"], json!(8080));

        // GET /api/settings hides the saved token the same way.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/api/settings").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the GET response must not contain the token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(body["firefly_token_hint"], json!("9999"));

        // Invalid URLs and unknown account types are rejected.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_url": "not a url" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 400, "invalid Firefly URL must be rejected");

        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "account_types": ["asset", "cryptocurrency"] }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 400, "unknown account types must be rejected");

        // Time ranges + default: the default must stay inside the list.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "time_ranges": ["7d", "14d"] }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            400,
            "dropping the current default range without a new default must fail"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(
                    json!({ "time_ranges": ["7d", "14d"], "default_time_range": "14d" })
                        .to_string(),
                )
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["default_time_range"], json!("14d"));

        // Cache TTL: 0 clears the override (falls back to the env value,
        // 300 in make_test_config); huge values are rejected.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "cache_ttl": 40000000 }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            400,
            "cache TTL above the cap must be rejected"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "cache_ttl": 0 }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["cache_ttl"], json!(300));

        // An empty firefly_token no longer clears the saved token: saving
        // other settings (the page loads the token field empty) must not
        // wipe it.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_token": "" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(
            body["firefly_token_hint"],
            json!("9999"),
            "an empty firefly_token must leave the saved token unchanged"
        );

        // Clearing the Firefly connection reverts to the env defaults: the
        // URL via an empty value, the token via firefly_token_clear. The
        // hint going from "9999" back to null proves the saved token is
        // gone (the env token "test_token" is under 12 characters).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_url": "", "firefly_token_clear": true }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["firefly_url"], json!("http://127.0.0.1:1"));
        assert!(body.get("firefly_token").is_none());
        assert_eq!(
            body["firefly_token_set"],
            json!(true),
            "the env token is in effect after the clear"
        );
        assert!(
            body["firefly_token_hint"].is_null(),
            "the saved token is gone: no hint for the env token"
        );

        // 8) Acceptance (R1.1, R1.2, R1.3): the saved token never leaves
        //    the server, unrelated PATCHes keep it, and test-firefly uses
        //    it without the browser ever seeing it.
        let saved_token = "saved_token_9f3k";

        // (a) Saving a token of 12+ characters: the PATCH response and a
        //     later GET carry no firefly_token key and the token string
        //     appears nowhere in the raw bodies; only the metadata is
        //     reported (set + last 4 characters).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(
                    json!({ "firefly_token": saved_token, "firefly_url": server.url() })
                        .to_string(),
                )
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the PATCH response must not contain the saved token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            body.get("firefly_token").is_none(),
            "the PATCH response must not return the Firefly token"
        );
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(
            body["firefly_token_hint"],
            json!("9f3k"),
            "the hint is the last 4 characters of the saved token"
        );

        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/api/settings").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the GET response must not contain the saved token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            body.get("firefly_token").is_none(),
            "the GET response must not return the Firefly token"
        );
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(body["firefly_token_hint"], json!("9f3k"));

        // test-firefly without a token key tests the saved token: the mock
        // only answers when the Authorization header carries it, proving
        // the server fills it in from the saved settings.
        let m_saved = server
            .mock("GET", "/v1/accounts")
            .match_query(mockito::Matcher::Any)
            .match_header(
                "authorization",
                mockito::Matcher::Exact(format!("Bearer {}", saved_token)),
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let resp = awt::call_service(
            &service,
            awt::TestRequest::post()
                .uri("/api/settings/test-firefly")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "url": server.url() }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(
            body["ok"],
            json!(true),
            "the saved token must pass the connection test: {}",
            body
        );
        m_saved.assert();

        // An empty token key behaves the same: the settings page loads the
        // token field empty, so the saved token is what gets tested.
        let m_saved_empty = server
            .mock("GET", "/v1/accounts")
            .match_query(mockito::Matcher::Any)
            .match_header(
                "authorization",
                mockito::Matcher::Exact(format!("Bearer {}", saved_token)),
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let resp = awt::call_service(
            &service,
            awt::TestRequest::post()
                .uri("/api/settings/test-firefly")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "url": server.url(), "token": "" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(
            body["ok"],
            json!(true),
            "an empty token must fall back to the saved token: {}",
            body
        );
        m_saved_empty.assert();

        // The fallback only applies to the saved Firefly URL. Testing any
        // other URL without a token is refused before a request is made,
        // so the saved token cannot be delivered to a caller's server.
        let mut other = mockito::Server::new_async().await;
        let m_other = other
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        for payload in [
            json!({ "url": other.url() }),
            json!({ "url": other.url(), "token": "" }),
        ] {
            let resp = awt::call_service(
                &service,
                awt::TestRequest::post()
                    .uri("/api/settings/test-firefly")
                    .insert_header(("content-type", "application/json"))
                    .set_payload(payload.to_string())
                    .to_request(),
            )
            .await;
            assert_eq!(resp.status(), 400, "no token fallback for another URL");
            let raw = awt::read_body(resp).await;
            assert!(!String::from_utf8_lossy(&raw).contains(saved_token));
        }
        m_other.assert();

        // A trailing slash on the saved URL still counts as the same URL:
        // the request is not refused (whether it then connects is up to
        // the client and the mock).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::post()
                .uri("/api/settings/test-firefly")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "url": format!("{}/", server.url()) }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(
            resp.status(),
            200,
            "the saved URL with a trailing slash is allowed"
        );

        // (c) A PATCH that changes another setting and omits firefly_token
        //     leaves the saved token unchanged.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "cache_ttl": 600 }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(body["cache_ttl"], json!(600));
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(
            body["firefly_token_hint"],
            json!("9f3k"),
            "an unrelated PATCH must not touch the saved token"
        );

        // (d) An empty firefly_token leaves the saved token unchanged.
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_token": "" }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the PATCH response must not contain the saved token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert_eq!(
            body["firefly_token_hint"],
            json!("9f3k"),
            "an empty firefly_token must leave the saved token unchanged"
        );

        // (e) firefly_token_clear reverts to the env token: the hint goes
        //     back to null ("test_token" is under 12 characters).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::patch()
                .uri("/api/settings")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "firefly_token_clear": true }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains(saved_token),
            "the PATCH response must not contain the saved token string anywhere"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert!(
            body["firefly_token_hint"].is_null(),
            "the env token is in effect after the clear"
        );

        // (b) With no saved token, the env token is never returned either:
        //     no firefly_token key, the env token string appears nowhere
        //     in the raw body, and there is no hint (under 12 characters).
        let resp = awt::call_service(
            &service,
            awt::TestRequest::get().uri("/api/settings").to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let raw = awt::read_body(resp).await;
        let text = String::from_utf8(raw.to_vec()).unwrap();
        assert!(
            !text.contains("test_token"),
            "the env token must not appear anywhere in the GET response"
        );
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(body.get("firefly_token").is_none());
        assert_eq!(body["firefly_token_set"], json!(true));
        assert!(body["firefly_token_hint"].is_null());

        // test-firefly with no saved token falls back to the env token.
        let m_env = server
            .mock("GET", "/v1/accounts")
            .match_query(mockito::Matcher::Any)
            .match_header("authorization", "Bearer test_token")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let resp = awt::call_service(
            &service,
            awt::TestRequest::post()
                .uri("/api/settings/test-firefly")
                .insert_header(("content-type", "application/json"))
                .set_payload(json!({ "url": server.url() }).to_string())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = awt::read_body_json(resp).await;
        assert_eq!(
            body["ok"],
            json!(true),
            "the env token must pass the connection test: {}",
            body
        );
        m_env.assert();

        // The effective config (what the client + pages actually use)
        // reflects the saved override.
        let override_settings = Settings {
            firefly_url: Some("https://firefly.example.com/api".to_string()),
            ..Default::default()
        };
        assert!(Storage::save_settings(&override_settings).is_ok());
        let eff = Config::effective(&make_test_config());
        assert_eq!(eff.firefly_url.as_str(), "https://firefly.example.com/api");
        assert_eq!(eff.firefly_token, "test_token");

        // Leave the shared temp database in the default state.
        let _ = Storage::save_settings(&Settings::default());
    }
}

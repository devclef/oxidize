/// Integration tests for GitHub issue #102: the "Last N months" average
/// cost must cover the N complete calendar months *before* the current
/// month. The fetched range ends on the last day of the previous month
/// (the current month is excluded), the monthly series always has exactly
/// N points (months without spend count as 0), the average divides the
/// total by N, and a requested budget with no spend at all still appears
/// in the result as an all-zero row.
///
/// Each mock server runs with `assert_on_drop: true`, so every per-chunk
/// `.expect(1)` is checked when the test ends. The mocks assert the exact
/// `start`/`end` query parameters of each `GET /v1/transactions` request,
/// one per calendar month of the window. Against the code before the fix
/// the range ended *today*, so the client requested one extra partial
/// chunk for the current month that matches no mock, the fetch fails and
/// the range/average tests fail; the no-spend test fails because the old
/// code dropped requested budgets without any dataset.
#[cfg(test)]
mod tests {
    use chrono::{Datelike, Duration, NaiveDate, Utc};
    use oxidize::client::FireflyClient;
    use oxidize::config::Config;
    use oxidize::models::{AvgCostBudget, AvgCostMode, AvgCostResponse, Exclusions};
    use serde_json::json;
    use std::sync::{LazyLock, Once, OnceLock};

    /// All tests run one at a time, and each test resets the shared
    /// persistent cache, so no test can observe state another test left
    /// behind (`DATA_DIR` and the SQLite `chart_cache` table are
    /// process-wide).
    static TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide OnceLock, so `init_data_dir` only takes effect on the
    /// first call. The `TempDir` lives in a static so it outlives every
    /// test (same pattern as tests/oxi_97_chunk_cache.rs).
    static TEMP_DIR: OnceLock<tempfile::TempDir> = OnceLock::new();

    /// Initialize the storage layer once per test binary (see TEMP_DIR).
    fn init_storage_once() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let dir = TEMP_DIR.get_or_init(|| tempfile::tempdir().expect("create temp dir"));
            oxidize::storage::init_data_dir(dir.path().to_string_lossy().into_owned());
        });
    }

    /// Drop every row of the persistent SQLite `chart_cache` so each test
    /// starts from an empty cache. A no-op while `DATA_DIR` is unset.
    fn reset_shared_persistent_cache() {
        oxidize::storage::PersistentCache::clear_all();
    }

    /// Helper to create a test config pointing to a mockito server.
    fn make_test_config(url: String) -> Config {
        Config {
            firefly_url: oxidize::config::FireflyUrl::validate(url).unwrap(),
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

    /// A mock server whose mocks assert their `.expect(n)` hit counts when
    /// they drop, at the end of the test.
    async fn mock_server() -> mockito::Server {
        mockito::Server::new_with_opts_async(mockito::ServerOpts {
            assert_on_drop: true,
            ..Default::default()
        })
        .await
    }

    /// Last day of the given month, formatted "%Y-%m-%d".
    fn last_day_of(year: i32, month: u32) -> String {
        let (next_year, next_month) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        (NaiveDate::from_ymd_opt(next_year, next_month, 1).unwrap() - Duration::days(1))
            .format("%Y-%m-%d")
            .to_string()
    }

    /// The expected "Last N months" window: it starts on the first day of
    /// the month N months before the current month, ends on the last day
    /// of the previous month, and spans the N complete months in between.
    fn expected_last_n_months(n: u32) -> (String, String, Vec<(i32, u32)>) {
        let now = Utc::now();
        let mut year = now.year();
        let mut month = now.month() as i32;
        for _ in 0..n {
            month -= 1;
            if month < 1 {
                month = 12;
                year -= 1;
            }
        }
        let start = NaiveDate::from_ymd_opt(year, month as u32, 1)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        let (end_year, end_month) = if now.month() == 1 {
            (now.year() - 1, 12)
        } else {
            (now.year(), now.month() - 1)
        };
        let end = last_day_of(end_year, end_month);
        let mut months = Vec::with_capacity(n as usize);
        let (mut my, mut mm) = (year, month as u32);
        for _ in 0..n {
            months.push((my, mm));
            if mm == 12 {
                my += 1;
                mm = 1;
            } else {
                mm += 1;
            }
        }
        (start, end, months)
    }

    /// The "Mon YYYY" label the client gives a month, e.g. "Feb 2026".
    fn month_label(year: i32, month: u32) -> String {
        let names = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!("{} {}", names[(month - 1) as usize], year)
    }

    /// One clearly-fake withdrawal charged to `budget` on the 15th of the
    /// month. Used for every non-empty chunk below.
    fn withdrawal_tx(budget: &str, amount: &str, year: i32, month: u32) -> serde_json::Value {
        json!({
            "data": [{
                "type": "transactions",
                "id": format!("tx-{}-{:02}-{}", budget, year, month),
                "attributes": {
                    "transactions": [{
                        "type": "withdrawal",
                        "amount": amount,
                        "source_id": "1",
                        "source_name": "Fake Checking",
                        "destination_id": "20",
                        "destination_name": "Fake Vendor",
                        "budget_name": budget,
                        "category_name": "FakeCategory",
                        "date": format!("{:04}-{:02}-15", year, month),
                        "currency_code": "USD",
                        "currency_symbol": "$"
                    }]
                }
            }]
        })
    }

    /// Register a mock for exactly one calendar-month chunk of
    /// `GET /v1/transactions`, asserting its `start`/`end` query params.
    /// The returned `Mock` must be bound for the whole test so its
    /// `.expect(1)` assertion runs on drop, after the call under test.
    async fn month_chunk_mock(
        server: &mut mockito::Server,
        year: i32,
        month: u32,
        body: serde_json::Value,
    ) -> mockito::Mock {
        server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded(
                    "start".to_string(),
                    format!("{:04}-{:02}-01", year, month),
                ),
                mockito::Matcher::UrlEncoded("end".to_string(), last_day_of(year, month)),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body.to_string())
            .expect(1)
            .create_async()
            .await
    }

    /// Register one mock per month of the expected window. `spend` maps a
    /// window index to (budget, amount) for the single month with spend;
    /// every other chunk returns an empty page.
    async fn register_window(
        server: &mut mockito::Server,
        months: &[(i32, u32)],
        spend: Option<(usize, &str, &str)>,
    ) -> Vec<mockito::Mock> {
        let mut mocks = Vec::with_capacity(months.len());
        for (i, (year, month)) in months.iter().enumerate() {
            let body = match spend {
                Some((idx, budget, amount)) if idx == i => {
                    withdrawal_tx(budget, amount, *year, *month)
                }
                _ => json!({ "data": [] }),
            };
            mocks.push(month_chunk_mock(server, *year, *month, body).await);
        }
        mocks
    }

    fn find_budget<'a>(response: &'a AvgCostResponse, name: &str) -> &'a AvgCostBudget {
        response
            .budgets
            .iter()
            .find(|b| b.budget_name == name)
            .unwrap_or_else(|| panic!("response has no {} budget", name))
    }

    /// LastNMonths with N=6: the fetched range starts on the first day of
    /// the month 6 months before the current month and ends on the last
    /// day of the previous month. The per-chunk mocks assert those exact
    /// `start`/`end` query params; a range ending in the current month
    /// would request a chunk no mock matches and the call would fail.
    #[tokio::test]
    async fn last_n_months_range_excludes_current_month() {
        let _guard = TEST_LOCK.lock().await;
        init_storage_once();
        reset_shared_persistent_cache();

        let (want_start, want_end, months) = expected_last_n_months(6);
        let mut server = mock_server().await;
        let _mocks = register_window(&mut server, &months, None).await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let response = client
            .get_avg_cost(
                Vec::new(),
                AvgCostMode::LastNMonths,
                6,
                None,
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("the 6 complete-month window should be fetched");

        assert_eq!(response.start_date, want_start);
        assert_eq!(response.end_date, want_end);
        assert_eq!(response.months_count, 6);
        // No spend anywhere: no budget rows at all.
        assert!(response.budgets.is_empty());
    }

    /// A budget that spent only in one of the 6 months: the series has
    /// exactly 6 points (the other five months are 0), `months_count` is
    /// 6, and the average divides the spend by 6.
    #[tokio::test]
    async fn average_over_six_months_counts_empty_months() {
        let _guard = TEST_LOCK.lock().await;
        init_storage_once();
        reset_shared_persistent_cache();

        let (_, _, months) = expected_last_n_months(6);
        let mut server = mock_server().await;
        let _mocks = register_window(&mut server, &months, Some((2, "Streaming", "600.00"))).await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let response = client
            .get_avg_cost(
                vec!["Streaming".to_string()],
                AvgCostMode::LastNMonths,
                6,
                None,
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("avg cost should succeed");

        assert_eq!(response.budgets.len(), 1);
        let budget = &response.budgets[0];
        assert_eq!(budget.budget_name, "Streaming");
        assert_eq!(budget.months_count, 6);
        assert_eq!(budget.monthly_data.len(), 6, "one point per window month");

        for (i, (year, month)) in months.iter().enumerate() {
            let point = &budget.monthly_data[i];
            assert_eq!(point.label, month_label(*year, *month));
            let want = if i == 2 { 600.0 } else { 0.0 };
            assert!(
                (point.amount - want).abs() < 1e-9,
                "month {}: expected {}, got {}",
                point.label,
                want,
                point.amount
            );
        }

        assert!((budget.total_spend - 600.0).abs() < 1e-9);
        assert!(
            (budget.average_cost - 600.0 / 6.0).abs() < 1e-9,
            "average divides by the 6 window months, got {}",
            budget.average_cost
        );
        assert!((budget.min_spend - 0.0).abs() < 1e-9);
        assert!((budget.max_spend - 600.0).abs() < 1e-9);
        assert_eq!(budget.currency_code.as_deref(), Some("USD"));
    }

    /// A requested budget with no spend at all is still present in the
    /// result: 6 zero points and zero total/average/min/max.
    #[tokio::test]
    async fn requested_budget_without_spend_is_all_zero() {
        let _guard = TEST_LOCK.lock().await;
        init_storage_once();
        reset_shared_persistent_cache();

        let (_, _, months) = expected_last_n_months(6);
        let mut server = mock_server().await;
        let _mocks = register_window(&mut server, &months, Some((0, "Gym", "120.00"))).await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let response = client
            .get_avg_cost(
                vec!["Gym".to_string(), "Dorm".to_string()],
                AvgCostMode::LastNMonths,
                6,
                None,
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("avg cost should succeed");

        assert_eq!(response.budgets.len(), 2, "both requested budgets appear");

        // The spend budget is computed over the full window.
        let gym = find_budget(&response, "Gym");
        assert_eq!(gym.months_count, 6);
        assert_eq!(gym.monthly_data.len(), 6);
        assert!((gym.total_spend - 120.0).abs() < 1e-9);
        assert!((gym.average_cost - 120.0 / 6.0).abs() < 1e-9);

        // The no-spend budget appears with all-zero points and stats.
        let dorm = find_budget(&response, "Dorm");
        assert_eq!(dorm.months_count, 6);
        assert_eq!(dorm.monthly_data.len(), 6);
        for (i, (year, month)) in months.iter().enumerate() {
            assert_eq!(dorm.monthly_data[i].label, month_label(*year, *month));
            assert!(
                dorm.monthly_data[i].amount.abs() < 1e-9,
                "every month of a no-spend budget is 0"
            );
        }
        assert!(dorm.total_spend.abs() < 1e-9);
        assert!(dorm.average_cost.abs() < 1e-9);
        assert!(dorm.min_spend.abs() < 1e-9);
        assert!(dorm.max_spend.abs() < 1e-9);
    }

    /// PreviousYearSameMonth is unchanged: the range covers only the
    /// target month (first day to last day) and `months_count` is 1.
    #[tokio::test]
    async fn previous_year_same_month_covers_one_month() {
        let _guard = TEST_LOCK.lock().await;
        init_storage_once();
        reset_shared_persistent_cache();

        let mut server = mock_server().await;
        // February 2025: a single fixed month, independent of the run date.
        let _txs_mock = month_chunk_mock(
            &mut server,
            2025,
            2,
            withdrawal_tx("Internet", "45.00", 2025, 2),
        )
        .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let response = client
            .get_avg_cost(
                vec!["Internet".to_string()],
                AvgCostMode::PreviousYearSameMonth,
                1,
                None,
                Some(2),
                Some(2025),
                &Exclusions::default(),
            )
            .await
            .expect("avg cost should succeed");

        assert_eq!(response.start_date, "2025-02-01");
        assert_eq!(response.end_date, "2025-02-28");
        assert_eq!(response.months_count, 1);
        assert_eq!(response.target_month, Some(2));
        assert_eq!(response.target_year, Some(2025));

        assert_eq!(response.budgets.len(), 1);
        let budget = &response.budgets[0];
        assert_eq!(budget.budget_name, "Internet");
        assert_eq!(budget.months_count, 1);
        assert_eq!(budget.monthly_data.len(), 1);
        assert_eq!(budget.monthly_data[0].label, "Feb 2025");
        assert!((budget.monthly_data[0].amount - 45.0).abs() < 1e-9);
        assert!((budget.average_cost - 45.0).abs() < 1e-9);
        assert!((budget.total_spend - 45.0).abs() < 1e-9);
        assert!((budget.min_spend - 45.0).abs() < 1e-9);
        assert!((budget.max_spend - 45.0).abs() < 1e-9);
    }
}

/// Integration tests for GitHub issue #98 (spec 03-transaction-fetch-speed
/// task 2, R2): simultaneous requests for the same month chunk share one
/// download (R2.1), a failed download is returned to every waiter and
/// never cached so the next request tries again (R2.2), and no entry
/// stays in the in-flight map after a download ends.
///
/// The shared-download test mocks `GET /v1/transactions` with a 300 ms
/// delay (`with_chunked_body` whose writer sleeps), so the two calls
/// started together with `tokio::join!` genuinely overlap. Each mock
/// server runs with `assert_on_drop: true`, so every `.expect(n)` is
/// checked when the test ends: against the code before the change the
/// two calls each run the paging loop and hit the mock twice, failing
/// the `.expect(1)` assertion; against the current code one caller
/// downloads and the other awaits the same result, so the mock is hit
/// exactly once.
///
/// Each test uses a fresh `FireflyClient` (fresh in-memory caches) and a
/// tempfile-backed `DATA_DIR`; the process-wide persistent SQLite tier is
/// cleared before every test so no test is served a summary another test
/// persisted.
#[cfg(test)]
mod tests {
    use oxidize::client::FireflyClient;
    use oxidize::config::Config;
    use oxidize::models::{ChartDataSet, ChartLine, Exclusions};
    use serde_json::json;
    use std::sync::{LazyLock, Once, OnceLock};
    use std::time::Duration;

    /// All tests run one at a time: `DATA_DIR` and the persistent
    /// `chart_cache` table are process-wide, and serializing the tests
    /// keeps the per-test reset below deterministic.
    static TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide `OnceLock`, so `init_data_dir` only takes effect on
    /// the first call. The `TempDir` lives in a static so it outlives
    /// every test (same pattern as tests/oxi_97_chunk_cache.rs).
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
    /// starts from an empty summary cache. Two of these tests call
    /// `get_earned_spent` over the same January range with the same
    /// filters, so they share one summary-cache key; without the reset a
    /// test could be served a summary another test persisted and skip the
    /// download its `.expect(n)` mock counts. No-op while `DATA_DIR` is
    /// unset.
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

    /// January 2026 fixture: a $100 deposit into account 1 and a $40
    /// "Groceries" withdrawal from account 1. Clearly fake test data.
    fn january_txs() -> serde_json::Value {
        json!({
            "data": [
                {
                    "type": "transactions",
                    "id": "101",
                    "attributes": {
                        "transactions": [
                            {
                                "type": "deposit",
                                "amount": "100.00",
                                "source_id": "99",
                                "source_name": "Employer",
                                "destination_id": "1",
                                "destination_name": "Checking",
                                "date": "2026-01-15",
                                "currency_code": "USD",
                                "currency_symbol": "$"
                            }
                        ]
                    }
                },
                {
                    "type": "transactions",
                    "id": "102",
                    "attributes": {
                        "transactions": [
                            {
                                "type": "withdrawal",
                                "amount": "40.00",
                                "source_id": "1",
                                "source_name": "Checking",
                                "destination_id": "50",
                                "destination_name": "Market",
                                "category_name": "Groceries",
                                "date": "2026-01-20",
                                "currency_code": "USD",
                                "currency_symbol": "$"
                            }
                        ]
                    }
                }
            ]
        })
    }

    /// Sum of every numeric value in a dataset's entries.
    fn sum_of(dataset: &ChartDataSet) -> f64 {
        dataset
            .entries
            .as_object()
            .map(|m| m.values().filter_map(|v| v.as_f64()).sum::<f64>())
            .unwrap_or(0.0)
    }

    /// Assert one exact entry of a dataset.
    fn assert_entry(dataset: &ChartDataSet, key: &str, expected: f64) {
        let value = dataset
            .entries
            .get(key)
            .unwrap_or_else(|| panic!("missing entry key {} in {}", key, dataset.entries))
            .as_f64()
            .unwrap_or_else(|| panic!("entry {} is not a number", key));
        assert!(
            (value - expected).abs() < 1e-9,
            "expected {} for entry {}, got {}",
            expected,
            key,
            value
        );
    }

    fn find_dataset<'a>(chart: &'a ChartLine, label: &str) -> &'a ChartDataSet {
        chart
            .iter()
            .find(|ds| ds.label == label)
            .unwrap_or_else(|| panic!("chart has no {} dataset", label))
    }

    /// Mock the January chunk exactly once; the writer sleeps `delay`
    /// before emitting the body, so any real download of the chunk takes
    /// that long and simultaneous callers genuinely overlap. The returned
    /// `Mock` must be bound for the whole test so its `.expect(1)`
    /// assertion runs on drop, after the calls under test.
    async fn slow_january_mock(
        server: &mut mockito::Server,
        delay: Duration,
        body: String,
    ) -> mockito::Mock {
        server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_chunked_body(move |writer| {
                std::thread::sleep(delay);
                writer.write_all(body.as_bytes())
            })
            .expect(1)
            .create_async()
            .await
    }

    /// The two aggregate calls these tests start together: earned/spent
    /// and expenses-by-category over the same one-month range, no account
    /// filters, so both need the very same transaction chunk.
    fn both_calls<'a>(
        client: &'a FireflyClient,
        exclusions: &'a Exclusions,
    ) -> (
        impl std::future::Future<Output = Result<ChartLine, String>> + 'a,
        impl std::future::Future<Output = Result<ChartLine, String>> + 'a,
    ) {
        let earned_spent = client.get_earned_spent(
            Some("2026-01-01".into()),
            Some("2026-01-31".into()),
            Some("1M".into()),
            None,
            None,
            exclusions,
        );
        let expenses = client.get_expenses_by_category(
            Some("2026-01-01".into()),
            Some("2026-01-31".into()),
            Some("1M".into()),
            None,
            None,
            exclusions,
        );
        (earned_spent, expenses)
    }

    /// R2.1: two aggregate calls over the same one-month range, started
    /// together with `tokio::join!` against a mock that takes 300 ms to
    /// answer, hit `GET /v1/transactions` exactly once and both return
    /// the same data.
    #[tokio::test]
    async fn simultaneous_calls_share_one_download() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let mut server = mock_server().await;
        let _txs_mock = slow_january_mock(
            &mut server,
            Duration::from_millis(300),
            january_txs().to_string(),
        )
        .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();
        let exclusions = Exclusions::default();

        let (earned_spent_f, expenses_f) = both_calls(&client, &exclusions);
        let (earned_spent, expenses) = tokio::join!(earned_spent_f, expenses_f);
        let earned_spent = earned_spent.expect("earned/spent should succeed");
        let expenses = expenses.expect("expenses should succeed");

        // Both callers got the fixture's aggregates: the $100 deposit is
        // earned, the $40 withdrawal is spent, in the single January
        // period bucket.
        let key = "2026-01-31T00:00:00+00:00";
        let earned = find_dataset(&earned_spent, "earned");
        let spent = find_dataset(&earned_spent, "spent");
        assert_eq!(earned.entries.as_object().map(|m| m.len()), Some(1));
        assert_eq!(spent.entries.as_object().map(|m| m.len()), Some(1));
        assert_entry(earned, key, 100.0);
        assert_entry(spent, key, 40.0);

        assert_eq!(expenses.len(), 1, "only the Groceries category");
        let groceries = &expenses[0];
        assert_eq!(groceries.label, "Groceries");
        assert_eq!(groceries.entries.as_object().map(|m| m.len()), Some(1));
        assert_entry(groceries, key, 40.0);
        assert_eq!(sum_of(find_dataset(&earned_spent, "spent")), 40.0);
    }

    /// R2.2: the mock answers 500; both simultaneous calls get the error,
    /// nothing is cached, and a later call makes a new request (one
    /// shared failed download plus the retry = two hits, asserted on
    /// drop).
    #[tokio::test]
    async fn failed_download_is_not_cached() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let mut server = mock_server().await;
        // Two hits total: the one shared failed download of the two
        // simultaneous calls, and the one request of the later call.
        // Against the code before the change the two simultaneous calls
        // each download, making three hits.
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(500)
            .with_header("content-type", "application/json")
            .with_body(json!({ "message": "boom" }).to_string())
            .expect(2)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();
        let exclusions = Exclusions::default();

        let (first, second) = tokio::join!(
            client.get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &exclusions
            ),
            client.get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &exclusions
            ),
        );

        // Every waiter of the failed download gets the error.
        let first_err = first.expect_err("first call should fail with the 500");
        let second_err = second.expect_err("second call should fail with the 500");
        assert!(
            first_err.contains("Failed to fetch transactions"),
            "first error should name the fetch failure, got: {first_err}"
        );
        assert!(
            second_err.contains("Failed to fetch transactions"),
            "second error should name the fetch failure, got: {second_err}"
        );

        // A later call makes a new request: the failure was never
        // cached, so it goes back to the mock (and fails again, because
        // the mock still answers 500).
        let third = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &exclusions,
            )
            .await
            .expect_err("later call should fail with the 500");
        assert!(
            third.contains("Failed to fetch transactions"),
            "later error should name the fetch failure, got: {third}"
        );
    }

    /// R2.1: when the shared download has ended, its in-flight entry is
    /// gone — `transaction_in_flight_count_for_test()` reads 0.
    #[tokio::test]
    async fn in_flight_map_is_empty_after_download() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let mut server = mock_server().await;
        let _txs_mock = slow_january_mock(
            &mut server,
            Duration::from_millis(300),
            january_txs().to_string(),
        )
        .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();
        let exclusions = Exclusions::default();

        let (earned_spent_f, expenses_f) = both_calls(&client, &exclusions);
        let (earned_spent, expenses) = tokio::join!(earned_spent_f, expenses_f);
        let earned_spent = earned_spent.expect("earned/spent should succeed");
        let expenses = expenses.expect("expenses should succeed");

        // The download really happened (not a vacuous 0): the fixture's
        // aggregates are in both charts.
        let key = "2026-01-31T00:00:00+00:00";
        assert_entry(find_dataset(&earned_spent, "earned"), key, 100.0);
        assert_eq!(expenses.len(), 1, "only the Groceries category");
        assert_eq!(expenses[0].label, "Groceries");
        assert_entry(&expenses[0], key, 40.0);

        assert_eq!(
            client.transaction_in_flight_count_for_test(),
            0,
            "no in-flight entry may survive after the download ends"
        );
    }
}

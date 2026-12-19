/// Integration tests for GitHub issue #97 (spec 03-transaction-fetch-speed
/// task 1, R1): raw transactions are cached in memory per month chunk, so
/// calls that differ only in chart endpoint or account filters share one
/// download, overlapping ranges share whole-month keys, `clear_all` drops
/// the chunks, and the chunk cache is never written to SQLite.
///
/// Each mock server runs with `assert_on_drop: true`, so every
/// `.expect(n)` is checked when the test ends: an unexpected extra
/// request (or a missing one) fails the test. Against the code before the
/// chunk cache, the shared-download tests request the same chunk once per
/// call and fail those assertions; against the current code they pass.
#[cfg(test)]
mod tests {
    use oxidize::client::FireflyClient;
    use oxidize::config::Config;
    use oxidize::models::{ChartDataSet, ChartLine, Exclusions};
    use serde_json::json;
    use std::sync::{LazyLock, Once, OnceLock};

    /// All tests run one at a time, which keeps the `chart_cache` COUNT(*)
    /// check deterministic no matter which order the harness picks. That is
    /// not enough on its own: the summary caches are two-tier, and once the
    /// storage test sets the process-wide DATA_DIR they write through to
    /// the shared `chart_cache` table. Each test therefore also calls
    /// `reset_shared_persistent_cache` before it runs, so a test is never
    /// served a summary another test persisted.
    static TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide OnceLock, so `init_data_dir` only takes effect on the
    /// first call. The `TempDir` lives in a static so it outlives every
    /// test (same pattern as tests/oxi_89_invalid_token.rs).
    static TEMP_DIR: OnceLock<tempfile::TempDir> = OnceLock::new();

    /// Initialize the storage layer once per test binary (see TEMP_DIR).
    fn init_storage_once() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let dir = TEMP_DIR.get_or_init(|| tempfile::tempdir().expect("create temp dir"));
            oxidize::storage::init_data_dir(dir.path().to_string_lossy().into_owned());
        });
    }

    /// Drop every row of the persistent SQLite `chart_cache`.
    ///
    /// `DATA_DIR` is a process-wide `OnceLock`: once
    /// `chunk_cache_not_written_to_sqlite` initializes storage, the
    /// two-tier summary caches write through to the shared `chart_cache`
    /// table for the rest of the binary. Two of these tests call
    /// `get_earned_spent` over the same range with the same filters, so
    /// they share one summary-cache key. The harness runs the tests in an
    /// order it picks, and serializing them with `TEST_LOCK` does not stop
    /// one test from being served the summary another test persisted: its
    /// first call then skips a download the `.expect(n)` mock counts.
    /// Clearing the persistent cache before each test makes every test
    /// start from an empty cache, so no test can ride another's download.
    /// It is a no-op while `DATA_DIR` is unset.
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

    /// January 2026 fixture spanning two accounts: a $40 "Groceries"
    /// withdrawal from account 1, a $70 "Rent" withdrawal from account 2,
    /// and a $100 deposit into account 1. Clearly fake test data.
    fn two_accounts_txs() -> serde_json::Value {
        json!({
            "data": [
                {
                    "type": "transactions",
                    "id": "201",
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
                                "date": "2026-01-15",
                                "currency_code": "USD",
                                "currency_symbol": "$"
                            }
                        ]
                    }
                },
                {
                    "type": "transactions",
                    "id": "202",
                    "attributes": {
                        "transactions": [
                            {
                                "type": "withdrawal",
                                "amount": "70.00",
                                "source_id": "2",
                                "source_name": "Savings",
                                "destination_id": "51",
                                "destination_name": "Landlord",
                                "category_name": "Rent",
                                "date": "2026-01-20",
                                "currency_code": "USD",
                                "currency_symbol": "$"
                            }
                        ]
                    }
                },
                {
                    "type": "transactions",
                    "id": "203",
                    "attributes": {
                        "transactions": [
                            {
                                "type": "deposit",
                                "amount": "100.00",
                                "source_id": "99",
                                "source_name": "Employer",
                                "destination_id": "1",
                                "destination_name": "Checking",
                                "date": "2026-01-10",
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

    /// Register one per-chunk mock that must be requested exactly once.
    /// The returned `Mock` must be bound for the whole test so its
    /// `.expect(1)` assertion runs on drop, after the calls under test.
    async fn chunk_mock(server: &mut mockito::Server, query: &str, body: String) -> mockito::Mock {
        server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(query.to_string()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body)
            .expect(1)
            .create_async()
            .await
    }

    /// R1.2: two different chart endpoints over the same one-month range
    /// share a single download, and both still return the fixture's
    /// aggregates.
    #[tokio::test]
    async fn earned_spent_then_expenses_share_one_download() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        let mut server = mock_server().await;
        // Exactly one download for the January chunk, shared by both calls.
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(january_txs().to_string())
            .expect(1)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let earned_spent = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("earned/spent should succeed");
        let expenses = client
            .get_expenses_by_category(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("expenses should succeed");

        // Same data as before the chunk cache: the $100 deposit is earned,
        // the $40 withdrawal is spent, in the single January period bucket.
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
    }

    /// R1.1: the cache key is the chunk start, end and type filter only —
    /// account filters are applied after the cache — so two calls with
    /// different `account_ids` over the same range share one download and
    /// each chart holds only its own accounts' transactions.
    #[tokio::test]
    async fn account_filters_share_one_download() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        let mut server = mock_server().await;
        // Exactly one download for the January chunk, shared by both calls.
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(two_accounts_txs().to_string())
            .expect(1)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let only_acct1 = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                Some(vec!["1".into()]),
                None,
                &Exclusions::default(),
            )
            .await
            .expect("account 1 call should succeed");
        let only_acct2 = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                Some(vec!["2".into()]),
                None,
                &Exclusions::default(),
            )
            .await
            .expect("account 2 call should succeed");

        let key = "2026-01-31T00:00:00+00:00";
        // Account 1: the $100 deposit in, the $40 groceries withdrawal out.
        assert_entry(find_dataset(&only_acct1, "earned"), key, 100.0);
        assert_entry(find_dataset(&only_acct1, "spent"), key, 40.0);
        // Account 2: only its $70 rent withdrawal; account 1's transactions
        // are not in this chart.
        assert_entry(find_dataset(&only_acct2, "earned"), key, 0.0);
        assert_entry(find_dataset(&only_acct2, "spent"), key, 70.0);
        assert_eq!(sum_of(find_dataset(&only_acct1, "spent")), 40.0);
        assert_eq!(sum_of(find_dataset(&only_acct2, "spent")), 70.0);
    }

    /// R1.3: overlapping ranges share the whole-month keys they have in
    /// common. January to March downloads Jan, Feb and Mar; the following
    /// February to April call reuses Feb and Mar from the cache and
    /// downloads only April. The per-chunk `.expect(1)` mocks assert this
    /// on drop: a re-request of Feb or Mar would break them.
    #[tokio::test]
    async fn overlapping_ranges_only_fetch_new_month() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        let mut server = mock_server().await;
        let empty = json!({ "data": [] }).to_string();

        let _jan = chunk_mock(
            &mut server,
            "start=2026-01-01&end=2026-01-31",
            empty.clone(),
        )
        .await;
        let _feb = chunk_mock(
            &mut server,
            "start=2026-02-01&end=2026-02-28",
            empty.clone(),
        )
        .await;
        let _mar = chunk_mock(
            &mut server,
            "start=2026-03-01&end=2026-03-31",
            empty.clone(),
        )
        .await;
        let _apr = chunk_mock(
            &mut server,
            "start=2026-04-01&end=2026-04-30",
            empty.clone(),
        )
        .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-03-31".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("January-March range should succeed");

        client
            .get_earned_spent(
                Some("2026-02-01".into()),
                Some("2026-04-30".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("February-April range should succeed");
    }

    /// R1.4: `clear_cache` routes to `DataCache::clear_all`, which drops
    /// the transaction chunk cache, so the same call downloads again
    /// instead of serving the cached chunk.
    #[tokio::test]
    async fn clear_all_forces_refetch() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        let mut server = mock_server().await;
        // Two downloads: one before the clear, one after it.
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(january_txs().to_string())
            .expect(2)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let first = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("first call should succeed");

        client.clear_cache();

        let second = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("second call should succeed");

        // Both calls reached the mock (expect(2)) and agree on the data.
        let key = "2026-01-31T00:00:00+00:00";
        assert_entry(find_dataset(&first, "earned"), key, 100.0);
        assert_entry(find_dataset(&first, "spent"), key, 40.0);
        assert_entry(find_dataset(&second, "earned"), key, 100.0);
        assert_entry(find_dataset(&second, "spent"), key, 40.0);
    }

    /// The chunk cache is memory only: fetching a range must not write any
    /// row to the SQLite `chart_cache` table. The fetch goes through
    /// `get_earned_spent_with_since`, which aggregates without caching the
    /// summary itself, so every row in `chart_cache` after this test could
    /// only have come from the raw-transaction chunk cache.
    #[tokio::test]
    async fn chunk_cache_not_written_to_sqlite() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();

        let mut server = mock_server().await;
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(january_txs().to_string())
            .expect(1)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();

        let chart = client
            .get_earned_spent_with_since(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                None,
                &Exclusions::default(),
            )
            .await
            .expect("fetch should succeed");
        // The chunk cache served real data: the fixture's aggregates are here.
        assert_entry(
            find_dataset(&chart, "spent"),
            "2026-01-31T00:00:00+00:00",
            40.0,
        );

        let db_path = TEMP_DIR
            .get()
            .expect("temp dir initialized")
            .path()
            .join("oxidize.db");
        let conn = rusqlite::Connection::open(&db_path).expect("open oxidize.db");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM chart_cache", [], |row| row.get(0))
            .expect("chart_cache table should exist");
        assert_eq!(
            count, 0,
            "the transaction chunk cache must not write to chart_cache"
        );
    }
}

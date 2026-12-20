/// Integration tests for GitHub issue #123: clearing the cache also
/// dropped chunk downloads in flight. A download that spanned a clear
/// wrote its result back into the just-cleared cache, and an ending
/// download removed whatever in-flight marker the key held, even a newer
/// caller's.
///
/// The first test mocks `GET /v1/transactions` with a 300 ms delay
/// (`with_chunked_body` whose writer sleeps) and a per-hit fixture
/// counter: the first hit serves fixture A ($100 deposit, no category),
/// the second serves fixture B ($70 deposit plus a $40 Groceries
/// withdrawal). A `tokio::join!` waiter polls the in-flight count and
/// clears the cache while the first download is still running. The mock
/// server runs with `assert_on_drop: true`, so the `.expect(2)` is
/// checked when the test ends. Against the code before the fix the
/// download writes fixture A back into the just-cleared chunk cache, the
/// second call is served that stale chunk: one mock hit and stale data,
/// failing both the fixture-B assertion and `.expect(2)`. Against the
/// current code the generation guard drops the stale write, the second
/// call downloads fixture B, and the third call (a different summary key,
/// same chunk) is served from the chunk cache without touching the mock.
///
/// The second test drives `DataCache` directly: after `clear_all`
/// replaces a chunk's in-flight cell, an ending download that still
/// holds the old cell must not remove the newer caller's marker
/// (`Arc::ptr_eq` identity). It cannot compile against the old
/// signatures, which is itself part of the proof.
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock, Once, OnceLock};
    use std::time::Duration;

    /// All tests run one at a time: `DATA_DIR` and the persistent
    /// `chart_cache` table are process-wide, and serializing the tests
    /// keeps the per-test reset below deterministic.
    static TEST_LOCK: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    /// One temp database for the whole test binary: `DATA_DIR` is a
    /// process-wide `OnceLock`, so `init_data_dir` only takes effect on
    /// the first call. The `TempDir` lives in a static so it outlives
    /// every test (same pattern as tests/oxi_98_shared_download.rs).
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
    /// starts from an empty summary cache. No-op while `DATA_DIR` is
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

    /// January 2026 fixture A: a $100 deposit into account 1, no category.
    /// Clearly fake test data.
    fn january_fixture_a() -> serde_json::Value {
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
                }
            ]
        })
    }

    /// January 2026 fixture B: a $70 deposit into account 1 and a $40
    /// "Groceries" withdrawal from account 1. Clearly fake test data.
    fn january_fixture_b() -> serde_json::Value {
        json!({
            "data": [
                {
                    "type": "transactions",
                    "id": "101",
                    "attributes": {
                        "transactions": [
                            {
                                "type": "deposit",
                                "amount": "70.00",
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

    /// Issue #123: a cache clear that lands while a chunk download is in
    /// flight must not leave the downloaded data in the cleared cache, and
    /// the next request must download fresh data instead of being served
    /// the pre-clear chunk.
    #[tokio::test]
    async fn clear_during_download_does_not_replay_stale_chunk() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let mut server = mock_server().await;

        // One mock, exactly two hits. The writer sleeps 300 ms before
        // emitting the body, so the first download genuinely spans the
        // cache clear below, and the hit counter serves fixture A on the
        // first hit and fixture B on the second.
        let hits = Arc::new(AtomicUsize::new(0));
        let fixture_a = january_fixture_a().to_string();
        let fixture_b = january_fixture_b().to_string();
        let _txs_mock = server
            .mock("GET", "/v1/transactions")
            .match_query(mockito::Matcher::Regex(
                "start=2026-01-01&end=2026-01-31".to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_chunked_body(move |writer| {
                std::thread::sleep(Duration::from_millis(300));
                let hit = hits.fetch_add(1, Ordering::SeqCst);
                let body = if hit == 0 { &fixture_a } else { &fixture_b };
                writer.write_all(body.as_bytes())
            })
            .expect(2)
            .create_async()
            .await;

        let client = FireflyClient::new(make_test_config(server.url())).unwrap();
        let exclusions = Exclusions::default();

        // The waiter: as soon as the January chunk is in flight, clear the
        // cache — mid-download. Bounded, so a download that never appears
        // in flight panics instead of hanging the test.
        let clear_mid_download = async {
            let started = std::time::Instant::now();
            loop {
                if client.transaction_in_flight_count_for_test() == 1 {
                    client.clear_cache();
                    return;
                }
                if started.elapsed() >= Duration::from_secs(5) {
                    panic!("the chunk download never appeared in flight within 5 s");
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };

        let first_f = client.get_earned_spent(
            Some("2026-01-01".into()),
            Some("2026-01-31".into()),
            Some("1M".into()),
            None,
            None,
            &exclusions,
        );
        let first = tokio::join!(first_f, clear_mid_download)
            .0
            .expect("first call should succeed");

        // The caller keeps the result: the first call still returns
        // fixture A's aggregates even though its chunk write was dropped
        // by the generation guard. The $100 deposit is earned, nothing is
        // spent, in the single January period bucket.
        let key = "2026-01-31T00:00:00+00:00";
        let earned = find_dataset(&first, "earned");
        assert_eq!(earned.entries.as_object().map(|m| m.len()), Some(1));
        assert_entry(earned, key, 100.0);
        assert_entry(find_dataset(&first, "spent"), key, 0.0);

        // The first call saved its earned/spent summary *after* the clear
        // (it builds the chart once the download ends). That summary would
        // mask the chunk cache — the layer issue #123 is about — so drop
        // it before the second call, leaving the state the clear was
        // meant to produce: no cached data anywhere.
        client.clear_earned_spent_cache();

        // A second call over the same range must download fresh: the stale
        // chunk write from the first download was dropped, so the chunk
        // cache is empty and the mock is hit a second time, serving
        // fixture B ($70 earned, $40 spent).
        let second = client
            .get_earned_spent(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &exclusions,
            )
            .await
            .expect("second call should succeed");
        assert_entry(find_dataset(&second, "earned"), key, 70.0);
        assert_entry(find_dataset(&second, "spent"), key, 40.0);

        // A third call with a different summary key (expenses by category,
        // same chunk) is served from the chunk cache — the second
        // download's data — without touching the mock: `.expect(2)` holds
        // on drop.
        let expenses = client
            .get_expenses_by_category(
                Some("2026-01-01".into()),
                Some("2026-01-31".into()),
                Some("1M".into()),
                None,
                None,
                &exclusions,
            )
            .await
            .expect("expenses call should succeed");
        assert_eq!(expenses.len(), 1, "only the Groceries category");
        assert_eq!(expenses[0].label, "Groceries");
        assert_entry(&expenses[0], key, 40.0);

        // Every download ended; no in-flight marker survives the sequence.
        assert_eq!(
            client.transaction_in_flight_count_for_test(),
            0,
            "no in-flight entry may survive the sequence"
        );
    }

    /// Issue #123: when a clear replaces a chunk's in-flight cell, an
    /// ending download that still holds the old cell must not remove the
    /// newer caller's marker. Drives `DataCache` directly; no mock server
    /// is needed.
    #[tokio::test]
    async fn remove_in_flight_after_clear_uses_cell_identity() {
        let _guard = TEST_LOCK.lock().await;
        let cache = oxidize::cache::DataCache::new(300);

        // The first download takes the cell for the January chunk.
        let (cell_a, _gen_a) = cache.in_flight_transaction_chunk("2026-01-01", "2026-01-31", None);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);

        // A clear bumps the generation and drops the in-flight map.
        cache.clear_all();
        assert_eq!(cache.transaction_in_flight_count_for_test(), 0);

        // The second download for the same key gets a fresh cell.
        let (cell_b, _gen_b) = cache.in_flight_transaction_chunk("2026-01-01", "2026-01-31", None);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);
        assert!(
            !Arc::ptr_eq(&cell_a, &cell_b),
            "the clear must have replaced the in-flight cell"
        );

        // The first download ends late: removing with its own (now stale)
        // cell must not touch the second caller's marker.
        cache.remove_in_flight_transaction_chunk("2026-01-01", "2026-01-31", None, &cell_a);
        assert_eq!(
            cache.transaction_in_flight_count_for_test(),
            1,
            "a stale cell must not remove a newer caller's in-flight marker"
        );

        // The second download ends: its own cell removes the marker.
        cache.remove_in_flight_transaction_chunk("2026-01-01", "2026-01-31", None, &cell_b);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 0);
    }
}

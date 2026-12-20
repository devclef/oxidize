/// Integration tests for GitHub issue #99 (spec 03-transaction-fetch-speed
/// task 3, R3): `fetch_all_transactions` fetches its monthly chunks
/// concurrently, four at a time (R3.1), so a full year of slow chunks
/// finishes in a fraction of the sequential time, never more than four
/// chunk downloads run at once (R3.2), and one failed chunk still fails
/// the whole call (R3.3).
///
/// mockito cannot sleep per request or count in-flight requests, so the
/// Firefly API is served from a raw `tokio::net::TcpListener`: a minimal
/// HTTP/1 responder that parses the `start`/`end`/`limit`/`page` query,
/// sleeps 300 ms per request, and records the maximum number of requests
/// it has had in flight in an `Arc<std::sync::Mutex>`. Each month answers
/// with one unique deposit of $100*month, so the returned chart proves
/// every month came back exactly once.
///
/// Each test uses a fresh `FireflyClient` (fresh in-memory caches, so no
/// chunk cache carries over between tests) and a tempfile-backed
/// `DATA_DIR` via a static `TempDir`; the process-wide persistent SQLite
/// tier is cleared before every test.
#[cfg(test)]
mod tests {
    use oxidize::client::FireflyClient;
    use oxidize::config::Config;
    use oxidize::models::{ChartDataSet, Exclusions};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex, Once, OnceLock};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// All tests run one at a time: `DATA_DIR` and the persistent
    /// `chart_cache` table are process-wide, and serializing the tests
    /// keeps the per-test reset deterministic.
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
    /// starts from an empty summary cache (no-op while `DATA_DIR` is
    /// unset).
    fn reset_shared_persistent_cache() {
        oxidize::storage::PersistentCache::clear_all();
    }

    /// Helper to create a test config pointing at the slow server.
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

    /// What the slow server has observed about in-flight requests.
    struct SlowServerStats {
        in_flight: Mutex<usize>,
        max_in_flight: Mutex<usize>,
    }

    /// The raw-socket Firefly stand-in and a handle to abort its accept
    /// loop when the test ends.
    struct SlowFirefly {
        url: String,
        stats: Arc<SlowServerStats>,
        accept: tokio::task::JoinHandle<()>,
    }

    impl Drop for SlowFirefly {
        fn drop(&mut self) {
            self.accept.abort();
        }
    }

    /// Bind a TCP listener on a free port of 127.0.0.1 and serve
    /// `GET /v1/transactions` with `delay` of sleep per request. The
    /// month whose `start` equals `fail_start` answers 500.
    async fn spawn_slow_firefly(delay: Duration, fail_start: Option<String>) -> SlowFirefly {
        let stats = Arc::new(SlowServerStats {
            in_flight: Mutex::new(0),
            max_in_flight: Mutex::new(0),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the slow server");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let spawned = stats.clone();
        let accept = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let stats = spawned.clone();
                let fail_start = fail_start.clone();
                tokio::spawn(handle_request(socket, stats, delay, fail_start));
            }
        });
        SlowFirefly { url, stats, accept }
    }

    /// Answer one HTTP/1 request: parse the request line, count the
    /// request as in flight, sleep `delay`, and send one month of
    /// transactions (or a 500 for the failed month). The connection is
    /// closed after the response.
    async fn handle_request(
        socket: tokio::net::TcpStream,
        stats: Arc<SlowServerStats>,
        delay: Duration,
        fail_start: Option<String>,
    ) {
        let mut socket = socket;
        let mut buf: Vec<u8> = Vec::new();
        let mut part = [0u8; 4096];
        // Read the request head; a GET carries no body.
        loop {
            match socket.read(&mut part).await {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&part[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => return,
            }
        }
        let head = String::from_utf8_lossy(&buf).into_owned();
        let line = head.lines().next().unwrap_or("");
        let mut words = line.split_whitespace();
        let method = words.next().unwrap_or("");
        let target = words.next().unwrap_or("");
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, q),
            None => (target, ""),
        };
        if method != "GET" || path != "/v1/transactions" {
            let _ = socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
            return;
        }
        let params: HashMap<String, String> = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let start = params.get("start").cloned().unwrap_or_default();

        {
            let mut in_flight = stats.in_flight.lock().expect("stats lock");
            *in_flight += 1;
            let mut max = stats.max_in_flight.lock().expect("stats lock");
            *max = (*max).max(*in_flight);
        }
        tokio::time::sleep(delay).await;
        *stats.in_flight.lock().expect("stats lock") -= 1;

        let (status, body) = match &fail_start {
            Some(f) if *f == start => (
                "500 Internal Server Error",
                json!({ "message": "boom" }).to_string(),
            ),
            _ => ("200 OK", month_payload(&start)),
        };
        let response = format!(
            "HTTP/1.1 {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            status,
            body.len(),
            body
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
    }

    /// One unique deposit per month: month `m` answers with a $100*m
    /// "Salary" deposit into account 1 on the 15th. Clearly fake test
    /// data.
    fn month_payload(start: &str) -> String {
        let year: i32 = start.get(..4).and_then(|y| y.parse().ok()).unwrap_or(2026);
        let month: u32 = start.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
        json!({
            "data": [
                {
                    "type": "transactions",
                    "id": format!("salary-{}-{:02}", year, month),
                    "attributes": {
                        "transactions": [
                            {
                                "type": "deposit",
                                "amount": format!("{:.2}", month as f64 * 100.0),
                                "source_id": "99",
                                "source_name": "Employer",
                                "destination_id": "1",
                                "destination_name": "Checking",
                                "date": format!("{:04}-{:02}-15", year, month),
                                "currency_code": "USD",
                                "currency_symbol": "$"
                            }
                        ]
                    }
                }
            ]
        })
        .to_string()
    }

    /// Last day of each month of 2026 (not a leap year).
    const MONTH_ENDS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    /// The `1M` period key for month `month` of 2026: the month's last
    /// day as `YYYY-MM-DDT00:00:00+00:00`.
    fn month_key(month: u32) -> String {
        format!(
            "2026-{:02}-{:02}T00:00:00+00:00",
            month,
            MONTH_ENDS[(month - 1) as usize]
        )
    }

    /// Find one dataset of a chart by label.
    fn find_dataset<'a>(chart: &'a [ChartDataSet], label: &str) -> &'a ChartDataSet {
        chart
            .iter()
            .find(|ds| ds.label == label)
            .unwrap_or_else(|| panic!("chart has no {label} dataset"))
    }

    /// The earned/spent call over a 2026 range, no account filters.
    fn earned_spent<'a>(
        client: &'a FireflyClient,
        start: &str,
        end: &str,
        exclusions: &'a Exclusions,
    ) -> impl std::future::Future<Output = Result<oxidize::models::ChartLine, String>> + 'a {
        client.get_earned_spent(
            Some(start.to_string()),
            Some(end.to_string()),
            Some("1M".to_string()),
            None,
            None,
            exclusions,
        )
    }

    /// R3.1: a 12-month range where every month takes ~300 ms to answer
    /// comes back complete in well under the sequential time (12 x 300 ms
    /// = 3.6 s). Against the pre-change sequential code the call takes
    /// ~3.6 s and fails this test's 2.5 s bound.
    #[tokio::test]
    async fn twelve_slow_months_finish_under_sequential_time() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let server = spawn_slow_firefly(Duration::from_millis(300), None).await;

        let client = FireflyClient::new(make_test_config(server.url.clone())).unwrap();
        let exclusions = Exclusions::default();
        let started = Instant::now();
        let chart = earned_spent(&client, "2026-01-01", "2026-12-31", &exclusions)
            .await
            .expect("full-year fetch should succeed");
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs_f32(2.5),
            "12 months of 300 ms chunks should finish in under 2.5 s with \
             four-way concurrency, took {elapsed:?}"
        );

        // Every month's unique deposit is present exactly once: the
        // earned bucket of month m holds exactly $100*m, and all 12
        // month buckets are present.
        let earned = find_dataset(&chart, "earned");
        assert_eq!(earned.entries.as_object().map(|m| m.len()), Some(12));
        for month in 1..=12u32 {
            let key = month_key(month);
            let value = earned
                .entries
                .get(&key)
                .unwrap_or_else(|| panic!("missing earned key {key} in {}", earned.entries))
                .as_f64()
                .unwrap_or_else(|| panic!("earned entry {key} is not a number"));
            assert!(
                (value - month as f64 * 100.0).abs() < 1e-9,
                "month {month} should hold ${}00, got {value}",
                month
            );
        }
    }

    /// R3.2: against the same slow server the recorded maximum in-flight
    /// count never exceeds 4, and reaches at least 2 — the chunks really
    /// run concurrently. Against the pre-change sequential code the max
    /// stays at 1 and the >= 2 half fails.
    #[tokio::test]
    async fn at_most_four_chunks_run_at_once() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let server = spawn_slow_firefly(Duration::from_millis(300), None).await;

        let client = FireflyClient::new(make_test_config(server.url.clone())).unwrap();
        let exclusions = Exclusions::default();
        earned_spent(&client, "2026-01-01", "2026-12-31", &exclusions)
            .await
            .expect("full-year fetch should succeed");

        let max = *server.stats.max_in_flight.lock().expect("stats lock");
        assert!(max <= 4, "never more than 4 chunks in flight, saw {max}");
        assert!(
            max >= 2,
            "chunks should overlap; sequential code stays at 1, saw {max}"
        );
    }

    /// R3.3: when the middle month of a 3-month range answers 500, the
    /// whole call fails with the fetch error.
    #[tokio::test]
    async fn one_failed_month_fails_the_whole_call() {
        let _guard = TEST_LOCK.lock().await;
        reset_shared_persistent_cache();
        init_storage_once();
        let server =
            spawn_slow_firefly(Duration::from_millis(300), Some("2026-04-01".into())).await;

        let client = FireflyClient::new(make_test_config(server.url.clone())).unwrap();
        let exclusions = Exclusions::default();
        let err = earned_spent(&client, "2026-03-01", "2026-05-31", &exclusions)
            .await
            .expect_err("the 500 month should fail the whole call");
        assert!(
            err.contains("Failed to fetch transactions"),
            "error should name the fetch failure, got: {err}"
        );
    }
}

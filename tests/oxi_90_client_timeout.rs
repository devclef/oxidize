/// Integration test for GitHub issue #90 (R4.3): a Firefly III server that
/// accepts the TCP connection and never answers must make the request fail
/// with an error within the configured timeout, instead of hanging forever.
///
/// Before the timeout change the shared reqwest client had no request
/// timeout, so this request would hang indefinitely.
#[cfg(test)]
mod tests {
    use oxidize::client::FireflyClient;
    use oxidize::config::{Config, FireflyUrl};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    fn make_test_config(url: String) -> Config {
        Config {
            firefly_url: FireflyUrl::validate(url).unwrap(),
            firefly_token: "test_token".to_string(),
            host: "127.0.0.1".to_string(),
            port: 8080,
            account_types: vec!["asset".to_string()],
            auto_fetch_accounts: false,
            data_dir: "/tmp".to_string(),
            cache_ttl: 300,
            firefly_timeout: 1,
            time_ranges: vec!["30d".to_string()],
            default_time_range: "30d".to_string(),
        }
    }

    /// A server that accepts the connection and never writes a byte, keeping
    /// every accepted stream alive for the thread's lifetime, so the client
    /// can get neither a response nor a close.
    #[tokio::test]
    async fn silent_server_fails_within_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind silent server");
        let addr = listener.local_addr().expect("listener address");

        std::thread::spawn(move || {
            let mut held: Vec<std::net::TcpStream> = Vec::new();
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                held.push(stream);
            }
            // Keep every accepted stream open until the thread ends, so the
            // client never sees a close either.
            std::mem::forget(held);
        });

        let client = FireflyClient::new(make_test_config(format!("http://{addr}"))).unwrap();

        let start = Instant::now();
        let result = client.get_accounts(None).await;
        let elapsed = start.elapsed();

        assert!(
            result.is_err(),
            "a server that accepts but never answers must produce an error"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "the request must fail within the 1s timeout (plus margin); took {elapsed:?}"
        );
    }
}

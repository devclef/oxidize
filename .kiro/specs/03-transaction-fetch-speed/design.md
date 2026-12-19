# Design: 03 Transaction fetch speed

## Where the time goes

`FireflyClient::fetch_all_transactions` (`src/client/mod.rs`) calls
`chunk_date_range`, which returns one `(start, end)` pair per calendar month
(the first and last chunk are clamped to the requested range). For each chunk
it pages through `GET /v1/transactions` (500 per page), collects the items in a
`HashMap` by transaction id, and only then applies `account_ids` and
`excluded_account_ids`. It has 16 callers. A widget that starts in 2019 makes
about 96 requests in a row, and the next widget over the same years makes them
again.

Split the function in two:

- `fetch_chunk(start, end, type_filter) -> Result<Arc<Vec<Value>>, String>`:
  the paging loop for one chunk, unchanged in behaviour (same query
  parameters, same `MAX_PAGES` guard, same error strings).
- `fetch_all_transactions`: asks for every chunk, merges by id as today, then
  filters by account as today. Its signature and return type do not change, so
  no caller changes.

## Chunk cache (R1)

Add a raw-transaction cache to `DataCache` in `src/cache.rs`:
`RwLock<HashMap<String, CacheEntry<Arc<Vec<serde_json::Value>>>>>`, with
`get_transaction_chunk`, `set_transaction_chunk` and `clear_transaction_chunks`.
Store the parsed values behind an `Arc`, not a JSON string, so a hit costs no
parsing. The key is `"{start}|{end}|{type_filter or '-'}"`. It is memory only:
do not write it to the SQLite `chart_cache` table (the rows would be large and
the data is cheap to fetch again after a restart).

Use the TTL the other setters use (see how `set_earned_spent` gets its
per-write TTL from the effective config). On every `set_transaction_chunk`,
remove entries that have expired. Call `clear_transaction_chunks` from
`clear_all`.

Sharing between overlapping ranges (R1.3) comes for free, because whole months
have the same key whatever range they were requested in. Only a clamped first
or last chunk has a key of its own.

## One download per chunk (R2)

Keep a map of in-flight downloads next to the cache, for example
`Mutex<HashMap<String, Arc<tokio::sync::OnceCell<...>>>>` or a per-key
`tokio::sync::Mutex`: take the key's lock, look in the cache again, download
only on a miss, store, release. Do not cache an `Err`. Remove the key's entry
from the in-flight map when the download ends, whether it worked or not.

## Parallel chunks (R3)

Fetch the chunks with a bound of 4. `tokio` is already a dependency (a
`JoinSet` with a `Semaphore`); `futures::stream::iter(..).buffer_unordered(4)`
is fine too if `futures` is added to `Cargo.toml`. Make the bound a constant.
The merged result goes through a `HashMap` by id, so chunk order does not
matter; do not add sorting that callers do not have today.

## Tests

`mockito` for the Firefly API, as in the other files under `tests/`. Create a
fresh `FireflyClient` per test so no cache carries over. For the tests that
need a slow server (R2, R3), make the mock slow with mockito's
`with_chunked_body` and a sleep in the writer, or serve from a
`tokio::net::TcpListener` in the test.

Every new test must fail on the code before the task's change and pass after
it. Say in the PR description how you checked.

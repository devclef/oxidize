# Design: 01 SQLite hardening

## Connections (R1)

`src/storage/mod.rs` opens a fresh `rusqlite::Connection` per operation in
three places: `init_data_dir`, `with_db_optional` and `with_db`. None sets a
busy timeout, so two overlapping writes can fail with `SQLITE_BUSY`.

- Add one private helper, e.g. `fn open_connection(path: &Path) -> rusqlite::Result<Connection>`,
  that opens the connection and calls `conn.busy_timeout(Duration::from_secs(5))`.
  All three call sites use it.
- In `init_db`, run `PRAGMA journal_mode=WAL;` once (it persists in the file).
  `with_db_optional` already checkpoints WAL; leave that as is.
- No connection pooling (out of scope).

## Test (R1.3)

An integration test in `tests/`: point the data dir at a `tempfile` directory,
spawn several threads (e.g. 8) that each create a widget and update it a few
times through `Storage`, join them, and assert every call returned `Ok`.
`DATA_DIR` is a process-wide `OnceLock`, so keep it in its own test file.

## Dependency (R2)

`once_cell = "1.19"` is listed in `Cargo.toml` but unused. Remove it and let
`cargo` update `Cargo.lock`.

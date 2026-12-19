# Tasks: 03 Transaction fetch speed

Each task is one GitHub issue, worked by one agent, and leaves `main` passing
`CI OK` and `policy`.

## Rules for every task

- `bash scripts/check.sh` passes (the Task Runner runs it after every step).
- Change only the files in the task's Scope.
- Every new test fails on the code before your change and passes after it.
  Say in the PR description how you checked.
- Read `requirements.md` and `design.md` in this folder first.

- [x] 1. Cache raw transactions per month chunk
  - Agent: `backend-dev` · Depends on: none
  - Scope: `src/client/mod.rs`, `src/cache.rs`, one new test file under `tests/`
  - Acceptance:
    - `fetch_all_transactions` keeps its signature; the paging loop for one chunk lives in its own function and its result is cached in memory per (chunk start, chunk end, type filter).
    - Test: with a mock `GET /v1/transactions` set to `.expect(1)` per chunk, calling `get_earned_spent` and then `get_expenses_by_category` over the same one-month range hits the mock once, and both return the same data as before.
    - Test: a call with one `account_ids` filter followed by a call with a different one over the same range hits the mock once, and each result contains only its own accounts' transactions.
    - Test: after a call over January to March, a call over February to April requests only April.
    - Test: after `clear_all()` on the cache the same call hits the mock again.
    - Expired chunk entries are removed when a new chunk is stored.
    - The chunk cache is not written to the SQLite `chart_cache` table.
  - _Requirements: R1.1, R1.2, R1.3, R1.4, R1.5_

- [ ] 2. Share one download between simultaneous requests
  - Agent: `backend-dev` · Depends on: 1
  - Scope: `src/client/mod.rs`, `src/cache.rs`, one new test file under `tests/`
  - Acceptance:
    - Test: two aggregate calls over the same range started together with `tokio::join!`, against a mock that takes 300 ms to answer, hit `GET /v1/transactions` once per chunk.
    - Test: when the mock answers 500, both simultaneous calls return `Err`, and a later call makes a new request (the failure is not cached).
    - No entry stays in the in-flight map after a download ends.
  - _Requirements: R2.1, R2.2_

- [ ] 3. Fetch month chunks four at a time
  - Agent: `backend-dev` · Depends on: 2
  - Scope: `src/client/mod.rs`, `Cargo.toml`, `Cargo.lock`, one new test file under `tests/`
  - Acceptance:
    - Chunks of one range are fetched concurrently with a constant bound of 4; pages inside a chunk stay sequential.
    - Test: a 12-month range against a server that takes 300 ms per request finishes in under 2.5 seconds (sequential would take 3.6) and returns every transaction from all 12 months exactly once.
    - Test: the server never sees more than 4 requests in flight at the same time.
    - Test: when one chunk answers 500 the whole call returns `Err` containing `Failed to fetch transactions`.
    - All existing tests pass without changes to their expected data.
  - _Requirements: R3.1, R3.2, R3.3_

# Tasks: 01 SQLite hardening

Each task is one GitHub issue, worked by one agent, and leaves `main` passing
`CI OK` and `policy`.

## Rules for every task

- `bash scripts/check.sh` passes (the Task Runner runs it after every step).
- Change only the files in the task's Scope.

- [ ] 1. Remove the unused once_cell dependency
  - Agent: `backend-dev` · Depends on: none
  - Scope: `Cargo.toml`, `Cargo.lock`
  - Acceptance:
    - `once_cell` is no longer listed under `[dependencies]` or `[dev-dependencies]` in `Cargo.toml`.
    - `cargo build --locked` and `cargo test --locked` pass with the updated `Cargo.lock`.
  - _Requirements: R2.1_

- [ ] 2. Add a SQLite busy timeout and WAL mode
  - Agent: `backend-dev` · Depends on: 1
  - Scope: `src/storage/mod.rs`, one new test file under `tests/`
  - Acceptance:
    - Every connection in `src/storage/mod.rs` is opened through one helper that sets a 5 second busy timeout.
    - `init_db` sets `journal_mode=WAL`.
    - A new integration test runs at least 8 threads that create and update widgets at the same time against one temp database, and asserts none returns an error.
  - _Requirements: R1.1, R1.2, R1.3_

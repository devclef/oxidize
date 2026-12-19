# Tasks: 02 Firefly credentials hardening

Each task is one GitHub issue, worked by one agent, and leaves `main` passing
`CI OK` and `policy`.

## Rules for every task

- `bash scripts/check.sh` passes (the Task Runner runs it after every step).
- Change only the files in the task's Scope.
- Every new test fails on the code before your change and passes after it.
  Say in the PR description how you checked.

- [x] 1. Stop returning the Firefly token from the settings API
  - Agent: `backend-dev` · Depends on: none
  - Scope: `src/models/settings.rs`, `src/handlers/settings.rs`, `tests/settings_test.rs`, `docs/src/14-settings.md`
  - Acceptance:
    - The JSON from `GET /api/settings` and `PATCH /api/settings` contains no `firefly_token` key and does not contain the token string anywhere, for a token from saved settings and for one from `FIREFLY_III_ACCESS_TOKEN`.
    - Both responses include `firefly_token_set` and `firefly_token_hint` (last 4 characters, or `null` when unset or under 12 characters).
    - A `PATCH` that omits `firefly_token` or sends `""` leaves the saved token unchanged; `"firefly_token_clear": true` reverts to the env token. Tests prove all three.
    - `POST /api/settings/test-firefly` with no or empty `token` tests the effective saved token (saved, else env).
  - _Requirements: R1.1, R1.2, R1.3, R2.3_

- [x] 2. Settings page keeps the token without displaying it
  - Agent: `frontend-dev` · Depends on: 1
  - Scope: `static/settings.html`, one new test file under `static/`
  - Acceptance:
    - On load the token field is empty and its placeholder says whether a token is saved, using `firefly_token_hint`.
    - Saving with the token field empty sends no `firefly_token` key; saving with a typed value sends it trimmed.
    - Test connection with an empty token field sends no `token` key.
    - A "Use the environment token" button, shown only when a token is saved, sends `"firefly_token_clear": true`.
    - Vitest tests cover all three, with `fetch` mocked.
  - _Requirements: R2.1, R2.2, R2.3, R2.4_

- [ ] 3. Reject tokens that are not valid header values
  - Agent: `backend-dev` · Depends on: 1
  - Scope: `src/client/mod.rs`, `src/models/settings.rs`, `src/handlers/settings.rs`, one new test file under `tests/`
  - Acceptance:
    - No `HeaderValue::from_str(...).unwrap()` remains in `src/client/mod.rs`; both call sites use one helper returning `Result<HeaderValue, String>`.
    - `PATCH /api/settings` with a token containing `\n` or `\u{1}` returns 400 and leaves the saved token unchanged.
    - `POST /api/settings/test-firefly` with such a token returns an error response, not a panic.
  - _Requirements: R3.1, R3.2_

- [ ] 4. Timeouts on the shared Firefly HTTP client
  - Agent: `backend-dev` · Depends on: 3
  - Scope: `src/client/mod.rs`, `src/config.rs`, `src/main.rs`, `README.md`, one new test file under `tests/`
  - Acceptance:
    - The shared client sets a 10 second connect timeout and a request timeout from `FIREFLY_TIMEOUT_SECS` (default 60); `README.md` documents the variable.
    - Building the shared client does not `unwrap()`.
    - A test points the client at a local `TcpListener` that accepts and never answers, with a 1 second timeout, and asserts the request returns `Err` in under 5 seconds.
  - _Requirements: R4.1, R4.2, R4.3_

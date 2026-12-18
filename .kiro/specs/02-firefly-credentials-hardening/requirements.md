# Requirements: 02 Firefly credentials hardening

The Firefly III access token is the one secret Oxidize holds. Today it leaks
to any browser that can reach the app, a malformed token crashes request
handling, and a hung Firefly server ties up workers forever. From
`docs/improvement-plan.md` (R1, part of S2 step 5 and R5), plus the header
panic found in review on 2026-12-18.

## R1 The token never leaves the server

- R1.1 `GET /api/settings` and the response of `PATCH /api/settings` never
  contain the Firefly token, whether it comes from saved settings or from
  `FIREFLY_III_ACCESS_TOKEN`.
- R1.2 Instead they report `firefly_token_set` (bool) and
  `firefly_token_hint` (the last 4 characters, or `null` when unset or
  shorter than 12 characters).
- R1.3 A `PATCH /api/settings` without `firefly_token`, or with an empty one,
  leaves the saved token unchanged. (Today an empty value clears it; that has
  to go, or the current settings page, which loads an empty field after R1.1,
  would wipe the token on every save.) Reverting to the env token is done by
  sending `"firefly_token": null` with `"firefly_token_clear": true`.

## R2 The settings page works without seeing the token

- R2.1 The token field starts empty, with a placeholder showing whether a token
  is saved (and its hint).
- R2.2 Saving sends `firefly_token` only when the user typed a new value, so
  saving other settings never overwrites or clears the token.
- R2.3 "Test connection" with an empty token field tests the saved token.
- R2.4 A "Use the environment token" button reverts a saved token.

## R3 A bad token is rejected, not a crash

- R3.1 `PATCH /api/settings` returns 400 for a token that is not a valid HTTP
  header value (control characters, newlines).
- R3.2 Building the `Authorization` header never panics: an invalid token
  surfaces as an `Err(String)` from the client.

## R4 Firefly calls cannot hang forever

- R4.1 The shared Firefly HTTP client has a connect timeout of 10 seconds and a
  request timeout (default 60 seconds, `FIREFLY_TIMEOUT_SECS` env var).
- R4.2 Building the client does not `unwrap()`.
- R4.3 A Firefly server that accepts the connection and never answers makes the
  request fail with an error within the timeout.
